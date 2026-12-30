use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiEvent, UiNode, UiNodeInspection, UiPointer, UiRect, UiTree, UiTreeFrame,
        UiVisual,
    },
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::build_ui_tree;

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use super::{
    comdef::{IPal4MenuShell, IPal4MenuShellImpl, IPal4MenuState},
    game_menu::menu_toolbar::TAB_NAMES,
    inventory_layout::{
        InventoryListFrame, InventoryListLayout, LIST_BODY, LIST_HEADER, LIST_SCROLLBAR,
        ScrollbarGeometry, legacy_text_cells,
    },
    menu_preview::{PreparedPreview, PreviewGesture},
    native_ui::{
        ArtworkBindings, ListChrome, MenuFrameContext, MenuScreenAction, MenuScreenResult,
        NativeAuthoredLabel, NativeLayout, NativePainter, NativeTable, Rect, Sprite, bitmap_level,
        group_nodes, hit_button, paint_region,
    },
};

const STATUS_NAMES: [&str; 12] = [
    "renwuanniu1",
    "renwuanniub",
    "renwuanniuc",
    "renwuanniud",
    "renwuanniu2",
    "renwuanniu2b2",
    "renwuanniu2c2",
    "renwuanniu2d2",
    "renwuanniu3",
    "renwuanniu3b3",
    "renwuanniu3c3",
    "renwuanniu3d3",
];
const ROLES: [&str; 4] = ["tianhe1", "hanlinsha1", "liumenli1", "ziying1"];
const EQUIPMENT_SLOTS: [&str; 6] = [
    "ImageRoleEquip1",
    "ImageRoleEquip4",
    "ImageRoleEquip2",
    "ImageRoleEquip3",
    "ImageRoleEquip5",
    "ImageRoleEquip6",
];
const LEVEL_LABEL: u32 = 4;
const FIRST_STAT: u32 = 5;
const FIRST_SLOT: u32 = 15;

struct EquipmentStats {
    role: i32,
    level: i32,
    portrait_tint: [f32; 3],
    values: [(String, i32); 10],
    equipped: [Option<String>; 6],
}

pub(super) struct PreparedEquipmentStats {
    stats: EquipmentStats,
    tree: UiTree,
    portraits: Vec<Sprite>,
    levels: Vec<(Sprite, f32, f32)>,
}

struct InventoryCell {
    name: String,
    value: String,
    gray: f32,
}

pub(super) struct InventoryRowsPaint {
    chrome: ListChrome,
    headers: [Sprite; 2],
    fractions: [f32; 2],
    cells: Vec<Option<InventoryCell>>,
}

fn equipment_stats_tree(art: &NativeLayout) -> UiTree {
    let mut nodes = Vec::new();
    for role in 0..4 {
        let name = format!("ImgRole{role}");
        let mut node = paint_region(role, "EquipmentPortrait", art.rect(&name));
        node.clip_custom_paint = false;
        nodes.push(node);
    }
    let mut level = paint_region(LEVEL_LABEL, "EquipmentLevel", art.rect("StaticLevel"));
    level.clip_custom_paint = false;
    nodes.push(level);
    for index in 0..10 {
        let name = format!("StaticAttr{}", index + 1);
        nodes.push(paint_region(FIRST_STAT + index, &name, art.rect(&name)));
    }
    for (index, name) in EQUIPMENT_SLOTS.into_iter().enumerate() {
        let r = art.rect(name);
        nodes.push(paint_region(
            FIRST_SLOT + index as u32,
            &format!("EquipmentSlotName{index}"),
            Rect {
                x: r.x + 24.,
                y: r.y + 4.,
                w: r.w - 24.,
                h: r.h - 4.,
            },
        ));
    }
    UiTree::from_roots(nodes)
}
const ELEMENTS: [&str; 5] = [
    "RoleWater",
    "RoleFire",
    "RoleThunder",
    "RoleWind",
    "RoleDust",
];
const STATUS_ART: u32 = 0x10000;
const STATUS_DETAILS: u32 = 0x20000;

struct StatusCardArt {
    glow: Rect,
    name: Rect,
    level: NativeAuthoredLabel,
    resources: [NativeAuthoredLabel; 3],
    stats: [NativeAuthoredLabel; 4],
    elements: [NativeAuthoredLabel; 5],
}

impl StatusCardArt {
    fn new(art: &NativeLayout, role: usize) -> Self {
        let suffix = role + 1;
        let parent = art.rect(&format!("RolePanel{suffix}"));
        let label = |name: &str| {
            let mut label = NativeAuthoredLabel::from_layout(art, name);
            label.bounds = label.bounds.relative_to(parent);
            label
        };
        Self {
            glow: art.rect(&format!("baise{suffix}")).relative_to(parent),
            name: art.rect(&format!("RoleName{suffix}")).relative_to(parent),
            level: label(&format!("RoleLevel{suffix}")),
            resources: ["jing", "shen", "qi"].map(|name| label(&format!("{name}{suffix}"))),
            stats: std::array::from_fn(|i| label(&format!("RoleInfo{suffix}_{}", i + 1))),
            elements: ELEMENTS.map(|name| label(&format!("{name}{suffix}"))),
        }
    }
}

fn status_tree(art: &NativeLayout) -> UiTree {
    let Some(layout) = &art.0 else {
        return UiTree::default();
    };
    let mut nodes = build_ui_tree(layout).roots().to_vec();
    nodes.retain(|node| {
        !(1..=4).any(|i| node.name == format!("baise{i}") || node.name == format!("RoleName{i}"))
    });
    for node in &mut nodes {
        node.id += STATUS_ART;
        if matches!(node.kind, ControlKind::Button { .. }) {
            node.kind = ControlKind::Static;
        }
        if (1..=4).any(|i| {
            ["ImgHp", "ImgMp", "ImgRage"]
                .iter()
                .any(|prefix| node.name == format!("{prefix}{i}"))
        }) {
            node.kind = ControlKind::ProgressBar {
                value: 0.,
                max: 1.,
                fill: std::mem::replace(&mut node.visual, UiVisual::None),
                horizontal: true,
            };
        }
    }
    for role in 0..4 {
        let name = format!("RolePanel{}", role + 1);
        let bounds = art.rect(&name);
        let ancestors = [art.find(&name), art.find(&format!("xiakuang{}", role + 1))];
        group_nodes(&mut nodes, role, &name, bounds, |node| {
            node.id >= STATUS_ART
                && ancestors
                    .iter()
                    .flatten()
                    .any(|&id| art.is_under(node.id - STATUS_ART, id))
        });
        let card = nodes.iter_mut().find(|node| node.id == role).unwrap();
        card.kind = hit_button(role, &name, bounds).kind;
        if let Some(portrait) = card.children.iter_mut().find(|node| node.name == name) {
            portrait.name = format!("StatusPortrait{}", role + 1);
        }
        let mut details = paint_region(
            STATUS_DETAILS + role,
            &format!("StatusDetails{}", role + 1),
            Rect {
                w: bounds.w,
                h: bounds.h,
                ..Rect::default()
            },
        );
        details.clip_custom_paint = false;
        card.children.push(details);
    }
    UiTree::from_roots(nodes)
}

struct StatusCard {
    role: usize,
    visual: usize,
    level: i32,
    resources: [String; 3],
    stats: [String; 4],
    elements: [String; 5],
}

const UP: u32 = 0;
const DOWN: u32 = 1;
const TRACK: u32 = 2;
const THUMB: u32 = 3;

pub(super) struct InventoryScrollbar {
    tree: UiTree,
    grab: Option<f32>,
    visuals: InventoryScrollbarVisuals,
}

#[derive(Clone, Copy, Default)]
pub(super) struct InventoryScrollbarVisuals {
    up: usize,
    down: usize,
    thumb_highlighted: bool,
}

impl InventoryScrollbar {
    pub(super) fn new() -> Self {
        Self {
            tree: UiTree::from_roots(
                [
                    (UP, "Up"),
                    (DOWN, "Down"),
                    (TRACK, "Track"),
                    (THUMB, "Thumb"),
                ]
                .into_iter()
                .map(|(id, name)| {
                    let mut node = UiNode::new(
                        id,
                        name,
                        UiRect::default(),
                        ControlKind::Button {
                            selected: false,
                            hover_sound: None,
                            click_sound: None,
                        },
                    );
                    node.report_pointer_press = matches!(id, TRACK | THUMB);
                    node
                })
                .collect(),
            ),
            grab: None,
            visuals: InventoryScrollbarVisuals::default(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.tree.reset_pointer();
        self.grab = None;
        self.visuals = InventoryScrollbarVisuals::default();
    }

    pub(super) fn dragging(&self) -> bool {
        self.grab.is_some()
    }

    pub(super) fn visuals(&self) -> InventoryScrollbarVisuals {
        self.visuals
    }

    fn update(
        &mut self,
        surface: &dyn radiance::ui::UiSurface,
        list: Rect,
        count: i32,
        offset: f32,
        pointer: UiPointer,
    ) -> f32 {
        let wheel = if list.contains(pointer.x, pointer.y) {
            pointer.wheel
        } else {
            0.
        };
        self.update_prepared(
            surface,
            InventoryListLayout::new(list).scrollbar(count, offset),
            offset,
            pointer,
            wheel,
        )
    }

    pub(super) fn update_prepared(
        &mut self,
        surface: &dyn radiance::ui::UiSurface,
        geometry: ScrollbarGeometry,
        mut offset: f32,
        mut pointer: UiPointer,
        wheel: f32,
    ) -> f32 {
        pointer.wheel = 0.;
        let step = (geometry.page * 0.1).max(1.);
        for (node, rect) in self.tree.roots_mut().iter_mut().zip([
            geometry.up,
            geometry.down,
            geometry.track,
            geometry.thumb,
        ]) {
            node.rect = UiRect::new(rect.x, rect.y, rect.w, rect.h);
            node.enabled = geometry.limit > 0.;
        }
        let (frame, events) = self
            .tree
            .update_frame(surface, [0.; 2], [1.; 2], pointer, None);
        let state = |id| frame.root_control_state(&self.tree.roots()[id as usize]);
        let arrow = |id| {
            let control = state(id);
            if control.pressed {
                2
            } else if control.hovered {
                1
            } else {
                0
            }
        };
        let thumb = state(THUMB);
        self.visuals = InventoryScrollbarVisuals {
            up: arrow(UP),
            down: arrow(DOWN),
            thumb_highlighted: thumb.hovered || thumb.pressed,
        };
        for event in events {
            match event {
                UiEvent::Pressed { id: THUMB, .. } => {
                    self.grab = Some(pointer.y - geometry.thumb.y)
                }
                UiEvent::Pressed { id: TRACK, .. } => {
                    offset += if pointer.y < geometry.thumb.y {
                        -geometry.page
                    } else {
                        geometry.page
                    };
                }
                UiEvent::Clicked { id: UP, .. } if pointer.released => offset -= step,
                UiEvent::Clicked { id: DOWN, .. } if pointer.released => offset += step,
                _ => {}
            }
        }
        let released = pointer.released && pointer.x.is_finite() && pointer.y.is_finite();
        if let Some(grab) = self.grab
            && (thumb.pressed || (released && thumb.enabled))
        {
            let span = geometry.track.h - geometry.thumb.h;
            if span > 0. {
                offset = (pointer.y - grab - geometry.track.y) / span * geometry.limit;
            }
        }
        if !thumb.pressed {
            self.grab = None;
        }
        offset - wheel * step
    }
}

pub(crate) struct Pal4MenuShell {
    game: ComRc<IPal4MenuState>,
    status: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    trees: RefCell<HashMap<i32, (usize, UiTree)>>,
    retained_art: RefCell<HashMap<i32, (UiTree, ArtworkBindings)>>,
    levels: RefCell<Vec<(Sprite, f32, f32)>>,
    glows: RefCell<Vec<Sprite>>,
    names: RefCell<Vec<Sprite>>,
    status_cards: RefCell<Option<[StatusCardArt; 4]>>,
    status_controls: RefCell<UiTree>,
    legacy_status_down: Cell<bool>,
    property_rows: RefCell<(ListChrome, [Sprite; 2])>,
    equipment_rows: RefCell<(ListChrome, [Sprite; 2])>,
    property_list: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    equipment_list: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    equipment_portraits: RefCell<Vec<Sprite>>,
    equipment_stats: RefCell<UiTree>,
    preview: RefCell<PreviewGesture>,
    saved: RefCell<(Vec<i32>, Vec<i32>, i32, i32)>,
    scroll: RefCell<InventoryScrollbar>,
    state: RefCell<[i32; 8]>,
}

ComObject_Pal4MenuShell!(super::Pal4MenuShell);

impl Pal4MenuShell {
    pub fn create(game: ComRc<IPal4MenuState>) -> ComRc<IPal4MenuShell> {
        ComRc::from_object(Self {
            game,
            status: RefCell::new(None),
            trees: RefCell::new(HashMap::new()),
            retained_art: RefCell::new(HashMap::new()),
            levels: RefCell::new(Vec::new()),
            glows: RefCell::new(Vec::new()),
            names: RefCell::new(Vec::new()),
            status_cards: RefCell::new(None),
            status_controls: RefCell::new(UiTree::from_roots(Vec::new())),
            legacy_status_down: Cell::new(false),
            property_rows: RefCell::new((
                ListChrome::default(),
                [Sprite::default(), Sprite::default()],
            )),
            equipment_rows: RefCell::new((
                ListChrome::default(),
                [Sprite::default(), Sprite::default()],
            )),
            property_list: RefCell::new(None),
            equipment_list: RefCell::new(None),
            equipment_portraits: RefCell::new(Vec::new()),
            equipment_stats: RefCell::new(UiTree::from_roots(Vec::new())),
            preview: RefCell::default(),
            saved: RefCell::new((Vec::new(), Vec::new(), 0, 0)),
            scroll: RefCell::new(InventoryScrollbar::new()),
            state: RefCell::new([0, -1, 0, -1, 0, 0, 0, 0]),
        })
    }

    fn prepare_equipment_stats(&self, role: i32, detail: i32, retained: bool) -> EquipmentStats {
        let level = self.game.member_value(role, 0);
        let required = self.game.equipment_level_limit(role, detail);
        let portrait_tint = if detail > 0 && (required <= 0 || level < required) {
            [147. / 255., 185. / 255., 222. / 255.]
        } else {
            [1.; 3]
        };
        EquipmentStats {
            role,
            level,
            portrait_tint,
            values: std::array::from_fn(|index| {
                let i = index as i32;
                let field = if i < 5 { i + 5 } else { i + 6 };
                let base = format!(" {}", self.game.member_value(role, field));
                let delta = if retained {
                    0
                } else {
                    self.game.equipment_comparison_delta(role, detail, field)
                };
                (base, delta)
            }),
            equipped: std::array::from_fn(|index| {
                let id = self.game.equipped_item(role, index as i32);
                (id > 0).then(|| self.game.item_name(id).to_owned())
            }),
        }
    }

    fn resource(&self, role: i32, current: i32, max: i32) -> String {
        format!(
            "{}/{}",
            self.game.member_value(role, current),
            self.game.member_value(role, max)
        )
    }

    fn prepare_status_card(&self, role: usize, visual: usize) -> StatusCard {
        let id = role as i32;
        let value = |stat| self.game.member_value(id, stat);
        StatusCard {
            role,
            visual,
            level: value(0),
            resources: [(1, 2), (3, 4), (16, 17)]
                .map(|(current, max)| self.resource(id, current, max)),
            stats: std::array::from_fn(|i| {
                let label = ["武 ", "防 ", "速 ", "运 "][i];
                let stat = value(5 + i as i32);
                if i == 3 {
                    format!("{label}{stat}  灵 {}", value(9))
                } else {
                    format!("{label}{stat}")
                }
            }),
            elements: std::array::from_fn(|i| value(11 + i as i32).to_string()),
        }
    }

    fn slot_position(control: i32) -> i32 {
        [0, 2, 3, 1, 4, 5]
            .get(control as usize)
            .copied()
            .unwrap_or(-1)
    }

    fn slot_control(position: i32) -> i32 {
        [0, 1, 4, 3, 2, 5]
            .get(position as usize)
            .copied()
            .unwrap_or(-1)
    }

    fn equipment_enabled(&self, role: i32, control: i32) -> bool {
        control > 0 && self.game.equipped_item(role, Self::slot_position(control)) > 0
    }

    fn list(&self, tab: i32) -> Rect {
        if tab == 2 {
            NativeLayout(self.equipment_list.borrow().clone()).rect("List")
        } else {
            NativeLayout(self.property_list.borrow().clone()).rect("PropertyList")
        }
    }

    fn prepare_cell(&self, tab: i32, role: i32, id: i32, quantity: i32) -> InventoryCell {
        let level = if tab == 2 {
            self.game.equipment_level_limit(role, id)
        } else {
            0
        };
        let gray = if tab == 2 && (level <= 0 || self.game.member_value(role, 0) < level) {
            0.5
        } else {
            0.
        };
        let value = if tab == 1 {
            quantity.to_string()
        } else if level > 0 {
            level.to_string()
        } else {
            "--".into()
        };
        InventoryCell {
            name: self.game.item_name(id).to_owned(),
            value,
            gray,
        }
    }

    pub(super) fn prepare_rows(
        &self,
        tab: i32,
        role: i32,
        frame: &InventoryListFrame,
    ) -> InventoryRowsPaint {
        let (chrome, headers) = if tab == 1 {
            self.property_rows.borrow().clone()
        } else {
            self.equipment_rows.borrow().clone()
        };
        InventoryRowsPaint {
            chrome,
            headers,
            fractions: if tab == 1 { [0.5, 0.4] } else { [0.6, 0.35] },
            cells: frame
                .rows
                .iter()
                .map(|row| {
                    row.cell
                        .filter(|&(id, _)| id > 0)
                        .map(|(id, quantity)| self.prepare_cell(tab, role, id, quantity))
                })
                .collect(),
        }
    }
}

impl InventoryCell {
    fn paint(&self, painter: NativePainter<'_>, cells: [Rect; 2]) {
        let gray = self.gray;
        for (bounds, text) in cells.into_iter().zip([&self.name, &self.value]) {
            painter.clipped(bounds, |painter| {
                painter.font_label(
                    [bounds.x + 7., bounds.y + 6.],
                    0.,
                    1,
                    [gray, gray, gray, 1.],
                    text,
                );
            });
        }
    }
}

impl InventoryRowsPaint {
    pub(super) fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        tree: &UiTree,
        resolved: &UiTreeFrame,
        frame: &InventoryListFrame,
        selected: i32,
        hovered: i32,
        scroll_visuals: InventoryScrollbarVisuals,
    ) {
        let Self {
            chrome,
            headers,
            fractions,
            cells,
        } = self;
        let body = frame.layout.paint_clip;
        tree.paint_frame_with(ui, resolved, &|_, ctx| {
            let scale = ctx.scale[0];
            let width = frame.layout.bounds.w * scale;
            let columns =
                fractions.map(|fraction| ui.pixel_aligned_native(width * fraction) / scale);
            let table = NativeTable { columns };
            let painter = NativePainter::for_node(ui, ctx);
            let [w, h] = ctx.logical_size;
            let bounds = Rect {
                w,
                h,
                ..Rect::default()
            };
            match ctx.id {
                LIST_HEADER => table.paint_header(
                    painter,
                    chrome,
                    bounds,
                    Rect {
                        h: 4.,
                        y: body.y - 4.,
                        ..body
                    }
                    .relative_to(frame.layout.header),
                    [(&headers[0], 37.), (&headers[1], 37.)],
                    true,
                ),
                LIST_BODY => {
                    table.paint_columns(painter, chrome, bounds);
                    for row in &frame.rows {
                        chrome.paint_separator(painter, bounds, row.separator_y - body.y);
                    }
                    for (row, cell) in frame.rows.iter().zip(cells) {
                        chrome.paint_brushes(
                            painter,
                            row.paint.relative_to(body),
                            selected == row.index,
                            hovered == row.index,
                            false,
                        );
                        if let Some(cell) = cell {
                            cell.paint(
                                painter,
                                row.text_cells(columns).map(|cell| cell.relative_to(body)),
                            );
                        }
                    }
                }
                LIST_SCROLLBAR => {
                    let ScrollbarGeometry {
                        up,
                        down,
                        track,
                        thumb,
                        ..
                    } = frame.scrollbar;
                    let origin = [ctx.bounds.x, ctx.bounds.y];
                    painter.sprite(&chrome.track, track.relative_to(up));
                    painter.sprite(&chrome.up[scroll_visuals.up], up.relative_to(up));
                    painter.sprite(&chrome.down[scroll_visuals.down], down.relative_to(up));
                    chrome.draw_thumb(
                        ui,
                        thumb.relative_to(up),
                        2.,
                        scroll_visuals.thumb_highlighted,
                        origin[0],
                        origin[1],
                        scale,
                    );
                }
                _ => {}
            }
        });
    }
}

impl Pal4MenuShell {
    pub(super) fn install_retained_art<'a>(
        &self,
        kind: i32,
        name: &str,
        layout: &ComRc<IUiLayoutHandle>,
        controls: &UiTree,
        required: impl IntoIterator<Item = &'a str>,
    ) {
        let art = build_ui_tree(layout);
        let bindings = ArtworkBindings::new(name, &art, controls, required);
        self.retained_art.borrow_mut().insert(kind, (art, bindings));
    }

    pub(super) fn prepare_retained_art(
        &self,
        frame: MenuFrameContext<'_>,
        layout: &ComRc<IUiLayoutHandle>,
        kind: i32,
        controls: (&UiTree, &radiance::ui::UiTreeFrame),
    ) -> super::native_ui::PreparedMenuArtwork {
        layout.set_animation_time(frame.clock);
        let retained = self.retained_art.borrow();
        let (tree, bindings) = retained
            .get(&kind)
            .expect("installed retained menu artwork");
        let mut tree = tree.clone();
        for node in tree.roots_mut() {
            node.visible = Self::inventory_art_visible(kind, &node.name);
        }
        bindings.prepare(tree, frame.origin, frame.scale, controls.0, controls.1)
    }

    fn inventory_art_visible(kind: i32, name: &str) -> bool {
        match kind {
            1 => ![
                "PropertyText",
                "PropertyLeftArrowButton",
                "PropertyRightArrowButton",
            ]
            .contains(&name),
            2 => name != "StaticRoleName" && !(0..4).any(|i| name == format!("ImgRole{i}")),
            _ => true,
        }
    }

    fn draw_menu_art(
        &self,
        ui: &ComRc<IUiHost>,
        layout: &ComRc<IUiLayoutHandle>,
        kind: i32,
        role: i32,
        category: i32,
        header: i32,
        focus: i32,
        highlight: i32,
        origin: [f32; 2],
        scale: f32,
        clock: f32,
        pointer: UiPointer,
    ) {
        layout.set_animation_time(clock);
        let properties = [
            "NewProp",
            "PropCure",
            "Attack",
            "Auxiliary",
            "PropMaterial",
            "PropScenario",
        ];
        let equipment = [
            "BtnEquipmentClass5",
            "BtnEquipmentClass0",
            "BtnEquipmentClass1",
            "BtnEquipmentClass2",
            "BtnEquipmentClass3",
            "BtnEquipmentClass4",
        ];
        let mut legacy = self.trees.borrow_mut();
        let tree = {
            let layout_key = &**layout as *const IUiLayoutHandle as usize;
            let entry = legacy
                .entry(kind)
                .or_insert_with(|| (layout_key, build_ui_tree(layout)));
            if entry.0 != layout_key {
                *entry = (layout_key, build_ui_tree(layout));
            }
            &mut entry.1
        };

        for node in tree.roots_mut() {
            let id = node.id as i32;
            let name = node.name.as_str();
            let mut visible = true;
            if kind == 3
                && ![
                    "youshang",
                    "xuecao",
                    "BtnSystem",
                    "ImgHpMask",
                    "ImgRageMask",
                ]
                .contains(&name)
            {
                visible = false;
            } else if kind == 7 && ["SceneTimer", "StaticTimer", "ImgMinimap"].contains(&name) {
                visible = false;
            } else if !Self::inventory_art_visible(kind, name) {
                visible = false;
            } else if kind == 0 {
                if (1..=4).any(|i| name == format!("baise{i}") || name == format!("RoleName{i}")) {
                    visible = false;
                } else {
                    let mut cur = id;
                    while cur >= 0 {
                        let ancestor = layout.window_name(cur);
                        for i in 0..4 {
                            if ancestor == format!("RolePanel{}", i + 1)
                                || ancestor == format!("xiakuang{}", i + 1)
                            {
                                visible = self.game.member_present(i);
                                cur = -1;
                                break;
                            }
                            if ancestor == format!("ImgCurtain{}", i + 1) {
                                visible = !self.game.member_present(i);
                                cur = -1;
                                break;
                            }
                        }
                        if cur >= 0 {
                            cur = layout.window_parent(cur);
                        }
                    }
                }
            }
            node.visible = visible;
            if !visible {
                continue;
            }

            let mut enabled = true;
            let mut sel = false;
            let mut slot_hover = false;
            if kind == 2 {
                for control in 0..6 {
                    if name == format!("ImageRoleEquip{}", control + 1) {
                        enabled = self.equipment_enabled(role, control);
                        slot_hover = focus >= 0 && highlight == control;
                    }
                }
            }
            if kind == 4 {
                for (tab, button) in TAB_NAMES.iter().enumerate() {
                    if name == *button {
                        enabled = self.game.tab_enabled(tab as i32);
                        sel = (if self.game.portable_save_active() {
                            1
                        } else {
                            self.game.active_tab()
                        }) == tab as i32;
                    }
                }
            }
            if matches!(kind, 1 | 2) {
                let buttons = if kind == 1 { &properties } else { &equipment };
                for (index, button) in buttons.iter().enumerate() {
                    if name == *button {
                        sel = category == index as i32 - 1;
                    }
                }
            }
            let header_hover = kind == 2
                && ((name == "BtnLeftArrow" && header == 1)
                    || (name == "BtnRightArrow" && header == 2));
            node.enabled = enabled;
            node.focused = header_hover || slot_hover;
            if let ControlKind::Button { selected, .. } = &mut node.kind {
                *selected = sel;
            }

            if kind == 0 {
                for r in 0..4 {
                    let (field, maximum) = if name == format!("ImgHp{}", r + 1) {
                        (1, 2)
                    } else if name == format!("ImgMp{}", r + 1) {
                        (3, 4)
                    } else if name == format!("ImgRage{}", r + 1) {
                        (16, 17)
                    } else {
                        continue;
                    };
                    let max = self.game.member_value(r, maximum);
                    let fraction = if max <= 0 {
                        0.
                    } else {
                        (self.game.member_value(r, field) as f32 / max as f32).clamp(0., 1.)
                    };
                    if let ControlKind::ProgressBar { value, .. } = &mut node.kind {
                        *value = fraction;
                    } else {
                        let fill = std::mem::replace(&mut node.visual, UiVisual::None);
                        node.kind = ControlKind::ProgressBar {
                            value: fraction,
                            max: 1.0,
                            fill,
                            horizontal: true,
                        };
                    }
                }
            }
        }
        if kind == 0 {
            tree.paint_artwork(ui, origin, scale, None, None);
        } else {
            tree.render(ui, origin, scale, pointer);
        }
    }
}

impl IPal4MenuShellImpl for Pal4MenuShell {
    fn state(&self, field: i32) -> i32 {
        usize::try_from(field)
            .ok()
            .and_then(|i| self.state.borrow().get(i).copied())
            .unwrap_or(0)
    }

    fn set_state(&self, field: i32, value: i32) {
        if let Some(i) = usize::try_from(field).ok() {
            if let Some(slot) = self.state.borrow_mut().get_mut(i) {
                *slot = value;
            }
        }
    }

    fn reset_state(&self, tab: i32) {
        self.status_controls.borrow_mut().reset_pointer();
        self.cancel_preview_gesture();
        self.legacy_status_down.set(false);
        let mut state = self.state.borrow_mut();
        *state = [
            0,
            -1,
            0,
            if self.game.inventory_count(tab, -1) > 0 {
                0
            } else {
                -1
            },
            0,
            0,
            0,
            0,
        ];
    }

    fn browse(&self, tab: i32, selected: i32, key: i32) -> i32 {
        let page = if tab == 2 { 4 } else { 6 };
        match key {
            40 if selected > 0 => selected - 1,
            42 => selected + 1,
            39 => (selected - page).max(0),
            41 => selected + page,
            _ => selected,
        }
    }

    fn scroll_input(
        &self,
        ui: ComRc<IUiHost>,
        tab: i32,
        count: i32,
        offset: f32,
        x: f32,
        y: f32,
        down: bool,
        press: bool,
        release: bool,
        wheel: f32,
    ) -> f32 {
        self.scroll.borrow_mut().update(
            &ui,
            self.list(tab),
            count,
            offset,
            UiPointer {
                x,
                y,
                down,
                clicked: press,
                released: release,
                wheel,
                ..UiPointer::default()
            },
        )
    }

    fn scroll_dragging(&self) -> bool {
        self.scroll.borrow().dragging()
    }
    fn clear_scroll(&self) {
        self.scroll.borrow_mut().reset();
    }

    fn capture_property_rows(&self, category: i32, first: i32, selected: i32) {
        let count = self.game.inventory_count(1, category);
        let detail = self.game.inventory_item(1, category, selected);
        let rows = (0..8)
            .map(|row| self.game.inventory_item(1, category, first + row))
            .collect::<Vec<_>>();
        let quantities = rows
            .iter()
            .map(|&id| {
                if id > 0 {
                    self.game.item_quantity(id)
                } else {
                    0
                }
            })
            .collect();
        *self.saved.borrow_mut() = (rows, quantities, count, detail);
    }

    fn saved_count(&self) -> i32 {
        self.saved.borrow().2
    }
    fn saved_detail(&self) -> i32 {
        self.saved.borrow().3
    }

    fn saved_item(&self, index: i32, first: i32) -> i32 {
        let row = index - first;
        usize::try_from(row)
            .ok()
            .and_then(|row| self.saved.borrow().0.get(row).copied())
            .unwrap_or(0)
    }

    fn saved_quantity(&self, id: i32) -> i32 {
        let saved = self.saved.borrow();
        saved
            .0
            .iter()
            .position(|&row| row == id)
            .and_then(|i| saved.1.get(i).copied())
            .unwrap_or_else(|| self.game.item_quantity(id))
    }

    fn clear_saved(&self) {
        *self.saved.borrow_mut() = (Vec::new(), Vec::new(), 0, 0);
    }

    fn draw_layout(
        &self,
        ui: ComRc<IUiHost>,
        layout: ComRc<IUiLayoutHandle>,
        kind: i32,
        role: i32,
        category: i32,
        header: i32,
        focus: i32,
        highlight: i32,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        down: bool,
        clock: f32,
    ) {
        self.draw_menu_art(
            &ui,
            &layout,
            kind,
            role,
            category,
            header,
            focus,
            highlight,
            [ox, oy],
            scale,
            clock,
            UiPointer::new([ox + x * scale, oy + y * scale], down, false),
        );
    }

    fn route(
        &self,
        input: ComRc<IInputService>,
        tab: i32,
        help: bool,
        actions: bool,
        forging_capture: bool,
    ) -> i32 {
        if help {
            return 1;
        }
        if input.key_pressed(38) || input.key_pressed(43) {
            if actions {
                return 2;
            }
            if tab == 4 && forging_capture {
                return 3;
            }
            if tab == 6 {
                return 4;
            }
            return 5;
        }
        if tab < 0 {
            return if self.game.available() && input.key_pressed(13) {
                6
            } else {
                11
            };
        }
        if tab == 6 {
            return 7;
        }
        if tab == 3 || tab == 4 || tab == 5 {
            if tab == 4 && forging_capture {
                return 9;
            }
            if (0..6).any(|i| input.key_pressed(27 + i)) {
                return 12;
            }
            return match tab {
                3 => 8,
                4 => 9,
                _ => 10,
            };
        }
        if actions {
            return 13;
        }
        0
    }

    fn route_tab(&self, input: ComRc<IInputService>) -> i32 {
        (0..6).find(|&i| input.key_pressed(27 + i)).unwrap_or(-1)
    }

    fn selection(&self, selected: i32, count: i32) -> i32 {
        if selected >= count {
            (count - 1).max(0)
        } else {
            selected.max(0)
        }
    }

    fn hover(&self, hovered: i32, count: i32) -> i32 {
        if hovered >= count { -1 } else { hovered }
    }

    fn row_at(&self, tab: i32, first: i32, offset: f32, x: f32, y: f32) -> i32 {
        InventoryListLayout::new(self.list(tab))
            .row_at(first, offset, x, y)
            .unwrap_or(-1)
    }

    fn item_text(
        &self,
        ui: ComRc<IUiHost>,
        tab: i32,
        role: i32,
        id: i32,
        quantity: i32,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        first_width: f32,
        second_width: f32,
    ) {
        self.prepare_cell(tab, role, id, quantity).paint(
            NativePainter::new(&ui, [ox, oy], scale),
            legacy_text_cells(x, y, [first_width, second_width]),
        );
    }

    fn equipment_stats(
        &self,
        ui: ComRc<IUiHost>,
        role: i32,
        detail: i32,
        retained: bool,
        ox: f32,
        oy: f32,
        scale: f32,
    ) {
        self.paint_equipment_stats(&ui, role, detail, retained, [ox, oy], scale, None);
    }

    fn preview(
        &self,
        ui: ComRc<IUiHost>,
        id: i32,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        press: bool,
        down: bool,
        clock: f32,
        ax: f32,
        ay: f32,
        aw: f32,
        ah: f32,
    ) -> i32 {
        self.paint_preview(
            MenuFrameContext {
                ui: &ui,
                origin: [ox, oy],
                scale,
                pointer: UiPointer::new([x, y], down, press),
                clock,
            },
            id,
            Rect {
                x: ax,
                y: ay,
                w: aw,
                h: ah,
            },
        )
    }

    fn reset_preview(&self) {
        self.preview.borrow_mut().reset();
    }

    fn role_direction(&self, input: ComRc<IInputService>, tab: i32) -> i32 {
        if tab == 1 {
            return 0;
        }
        if input.key_pressed(17) {
            -1
        } else if input.key_pressed(5) {
            1
        } else {
            0
        }
    }

    fn next_role(&self, role: i32, direction: i32) -> i32 {
        let mut candidate = role;
        for _ in 0..4 {
            candidate = (candidate + direction + 4) % 4;
            if self.game.member_present(candidate) {
                return candidate;
            }
        }
        role
    }

    fn equipment_focus(&self, role: i32) -> i32 {
        (0..6)
            .find(|&control| self.equipment_enabled(role, control))
            .unwrap_or(-1)
    }

    fn equipment_move(&self, role: i32, focus: i32, direction: i32) -> i32 {
        let mut candidate = focus;
        for _ in 0..6 {
            candidate = (candidate + direction + 6) % 6;
            let control = Self::slot_control(candidate);
            if self.equipment_enabled(role, control) {
                return candidate;
            }
        }
        focus
    }

    fn equipment_position(&self, control: i32) -> i32 {
        Self::slot_position(control)
    }
    fn equipment_control(&self, position: i32) -> i32 {
        Self::slot_control(position)
    }

    fn scroll_limit(&self, tab: i32, count: i32) -> f32 {
        InventoryListLayout::new(self.list(tab)).scroll_limit(count)
    }

    fn scroll_first(&self, tab: i32, count: i32, offset: f32) -> i32 {
        InventoryListLayout::new(self.list(tab))
            .scroll_window(count, offset)
            .0
    }

    fn show_selection(&self, tab: i32, selected: i32, offset: f32) -> f32 {
        InventoryListLayout::new(self.list(tab)).reveal(selected, offset)
    }

    fn paint_list(
        &self,
        ui: ComRc<IUiHost>,
        tab: i32,
        ox: f32,
        oy: f32,
        scale: f32,
        _x: f32,
        _y: f32,
        _down: bool,
        first: i32,
        offset: f32,
        count: i32,
        visible: i32,
        selected: i32,
        hovered: i32,
        _dragging: bool,
    ) {
        if scale > 0. {
            let frame = InventoryListLayout::new(self.list(if tab == 1 { 1 } else { 2 })).prepare(
                first,
                (first + visible + 2).min(count),
                count,
                offset,
                [],
            );
            let tree = UiTree::from_roots(Vec::from(frame.layout.paint_nodes()));
            let resolved = tree.artwork_frame([ox, oy], scale, None, None);
            self.prepare_rows(tab, 0, &frame).paint(
                &ui,
                &tree,
                &resolved,
                &frame,
                selected,
                hovered,
                self.scroll.borrow().visuals(),
            );
        }
    }

    fn install(
        &self,
        status: Option<ComRc<IUiLayoutHandle>>,
        properties: Option<ComRc<IUiLayoutHandle>>,
        equipment: Option<ComRc<IUiLayoutHandle>>,
    ) {
        let art = NativeLayout(status.clone());
        let property_art = NativeLayout(properties.clone());
        let equipment_art = NativeLayout(equipment.clone());
        *self.equipment_stats.borrow_mut() = equipment_stats_tree(&equipment_art);
        *self.property_rows.borrow_mut() = (
            ListChrome::from_window(&property_art, "PropertyList"),
            [
                property_art.sprite("zi0", "mingcheng"),
                property_art.sprite("zi0", "shuliang"),
            ],
        );
        *self.equipment_rows.borrow_mut() = (
            ListChrome::from_window(&equipment_art, "List"),
            [
                equipment_art.sprite("zi0", "mingcheng"),
                equipment_art.sprite("zi0", "dengji"),
            ],
        );
        *self.property_list.borrow_mut() = properties;
        *self.equipment_list.borrow_mut() = equipment;
        let portraits = ["tou1", "tou2", "tou4", "tou3"]
            .iter()
            .map(|image| equipment_art.sprite("gy0", image))
            .collect();
        *self.equipment_portraits.borrow_mut() = portraits;
        let glows = ["huangse", "huose"]
            .iter()
            .map(|image| art.sprite("kuang0", image))
            .collect();
        let names = STATUS_NAMES
            .iter()
            .map(|image| art.sprite("kuang0", image))
            .collect();
        for (i, image) in ROLES.iter().enumerate() {
            art.image(&format!("RolePanel{}", i + 1), 0, "kuang0", image);
        }
        *self.status_controls.borrow_mut() = status_tree(&art);
        self.legacy_status_down.set(false);
        *self.glows.borrow_mut() = glows;
        *self.names.borrow_mut() = names;
        *self.levels.borrow_mut() = equipment_art.bitmap_font("Level_font");
        *self.status_cards.borrow_mut() = status
            .as_ref()
            .map(|_| std::array::from_fn(|role| StatusCardArt::new(&art, role)));
        *self.status.borrow_mut() = status;
    }

    fn paint_status(
        &self,
        ui: ComRc<IUiHost>,
        ox: f32,
        oy: f32,
        scale: f32,
        x: f32,
        y: f32,
        press: bool,
        release: bool,
    ) -> bool {
        // The script ABI carries edges, but not the held state.
        let down = x >= 0. && !release && (press || self.legacy_status_down.get());
        self.legacy_status_down.set(down);
        let result = self.paint_status_screen(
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
            #[cfg(feature = "agent")]
            None,
        );
        matches!(result.action, Some(MenuScreenAction::SelectLeader(role)) if self.game.set_leader(role))
    }
}

impl Pal4MenuShell {
    pub(super) fn cancel_preview_gesture(&self) {
        self.preview.borrow_mut().cancel();
    }

    pub(super) fn paint_preview(&self, frame: MenuFrameContext<'_>, id: i32, area: Rect) -> i32 {
        let Some(preview) = self.prepare_preview(frame, id, area) else {
            return 0;
        };
        preview.paint(frame.ui, None);
        preview.texture
    }

    pub(super) fn prepare_preview(
        &self,
        frame: MenuFrameContext<'_>,
        id: i32,
        area: Rect,
    ) -> Option<PreparedPreview> {
        self.prepare_preview_with(frame, id, area, |id, w, h, yaw| {
            self.game.preview_texture(id, w, h, yaw)
        })
    }

    pub(super) fn prepare_preview_with(
        &self,
        frame: MenuFrameContext<'_>,
        id: i32,
        area: Rect,
        request_texture: impl FnOnce(i32, f32, f32, f32) -> i32,
    ) -> Option<PreparedPreview> {
        let (resolved, yaw) = self.preview.borrow_mut().prepare(frame, id, area)?;
        let scale = frame.scale;
        let texture = request_texture(id, area.w * scale, area.h * scale, yaw);
        Some(self.preview.borrow().prepare_artwork(resolved, texture))
    }

    fn paint_equipment_stats(
        &self,
        ui: &ComRc<IUiHost>,
        role: i32,
        detail: i32,
        retained: bool,
        origin: [f32; 2],
        scale: f32,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        self.prepare_equipment_presentation(role, detail, retained)
            .paint(ui, origin, scale, inspection);
    }

    pub(super) fn prepare_equipment_presentation(
        &self,
        role: i32,
        detail: i32,
        retained: bool,
    ) -> PreparedEquipmentStats {
        let stats = self.prepare_equipment_stats(role, detail, retained);
        let mut tree = self.equipment_stats.borrow().clone();
        for node in tree.roots_mut() {
            node.visible = node.rect.width > 0.
                && node.rect.height > 0.
                && match node.id {
                    0..LEVEL_LABEL => node.id as i32 == stats.role,
                    FIRST_SLOT.. => stats.equipped[(node.id - FIRST_SLOT) as usize].is_some(),
                    _ => true,
                };
        }
        PreparedEquipmentStats {
            stats,
            tree,
            portraits: self.equipment_portraits.borrow().clone(),
            levels: self.levels.borrow().clone(),
        }
    }
}

impl PreparedEquipmentStats {
    pub(super) fn paint(
        &self,
        ui: &ComRc<IUiHost>,
        origin: [f32; 2],
        scale: f32,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        let Self {
            stats,
            tree,
            portraits,
            levels,
        } = self;
        let frame = tree.artwork_frame(origin, scale, None, None);
        tree.paint_frame_with(ui, &frame, &|_, ctx| {
            let painter = NativePainter::for_node(ui, ctx);
            let [w, h] = ctx.logical_size;
            let bounds = Rect {
                w,
                h,
                ..Rect::default()
            };
            let [x, y] = [ctx.bounds.x, ctx.bounds.y];
            let black = [0., 0., 0., 1.];
            match ctx.id {
                0..LEVEL_LABEL => {
                    if let Some(sprite) = portraits.get(ctx.id as usize) {
                        sprite.draw_tinted(ui, bounds, x, y, scale, stats.portrait_tint);
                    }
                }
                LEVEL_LABEL => {
                    if !bitmap_level(levels, ui, stats.level, bounds, x, y, scale) {
                        painter.clipped(bounds, |painter| {
                            painter.font_label([0.; 2], 0., 1, black, &stats.level.to_string());
                        });
                    }
                }
                FIRST_STAT..FIRST_SLOT => {
                    let (base, delta) = &stats.values[(ctx.id - FIRST_STAT) as usize];
                    painter.font_label([0.; 2], 0., 0, black, base);
                    if *delta != 0 {
                        let x = ui.text_width_native(0, 13. * scale, base) / scale;
                        painter.signed_delta([x, 0.], *delta);
                    }
                }
                FIRST_SLOT.. => {
                    if let Some(text) = &stats.equipped[(ctx.id - FIRST_SLOT) as usize] {
                        painter.font_label([0.; 2], 0., 1, black, text);
                    }
                }
            }
        });
        if let Some(nodes) = inspection {
            tree.append_inspection(&frame, nodes);
        }
    }
}

impl Pal4MenuShell {
    pub(super) fn paint_status_screen(
        &self,
        context: MenuFrameContext<'_>,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> MenuScreenResult {
        let MenuFrameContext { ui, pointer, .. } = context;
        let cards_art = self.status_cards.borrow();
        let Some(cards_art) = cards_art.as_ref() else {
            return MenuScreenResult::default();
        };
        let leader = self.game.leader();
        let present: [bool; 4] = std::array::from_fn(|role| self.game.member_present(role as i32));
        let mut controls = self.status_controls.borrow_mut();
        for (role, &present) in present.iter().enumerate() {
            let card = controls
                .node_mut(role as u32)
                .expect("installed Status card");
            card.visible = present && card.rect.width > 0. && card.rect.height > 0.;
            card.set_selected(present && role as i32 == leader);
            let suffix = role + 1;
            if let Some(curtain) = controls.node_by_name_mut(&format!("ImgCurtain{suffix}")) {
                curtain.visible = !present;
            }
            if present {
                for (prefix, field, maximum) in
                    [("ImgHp", 1, 2), ("ImgMp", 3, 4), ("ImgRage", 16, 17)]
                {
                    if let Some(node) = controls.node_by_name_mut(&format!("{prefix}{suffix}"))
                        && let ControlKind::ProgressBar { value, .. } = &mut node.kind
                    {
                        let max = self.game.member_value(role as i32, maximum);
                        *value = if max <= 0 {
                            0.
                        } else {
                            (self.game.member_value(role as i32, field) as f32 / max as f32)
                                .clamp(0., 1.)
                        };
                    }
                }
            }
        }
        let (resolved, events) = controls.update_frame(
            ui,
            context.origin,
            [context.scale; 2],
            context.screen_pointer(),
            None,
        );
        let next_leader = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } if pointer.released && id as i32 != leader => {
                Some(id as i32)
            }
            _ => None,
        });
        let cards: [Option<StatusCard>; 4] = std::array::from_fn(|role| {
            let node = controls.node(role as u32).unwrap();
            node.visible.then(|| {
                let control = resolved.root_control_state(node);
                let visual = if control.selected {
                    2
                } else if control.hovered {
                    1
                } else {
                    0
                };
                self.prepare_status_card(role, visual)
            })
        });
        let glows = self.glows.borrow();
        let names = self.names.borrow();
        let levels = self.levels.borrow();
        controls.paint_frame_with(ui, &resolved, &|_, ctx| {
            let Some(card) = &cards[(ctx.id - STATUS_DETAILS) as usize] else {
                return;
            };
            let art = &cards_art[card.role];
            let painter = NativePainter::for_node(ui, ctx);
            if card.visual > 0 && glows.len() == 2 {
                painter.sprite(&glows[card.visual - 1], art.glow);
            }
            if let Some(sprite) = names.get(card.visual * ROLES.len() + card.role) {
                painter.sprite(sprite, art.name);
            }
            if !bitmap_level(
                &levels,
                ui,
                card.level,
                art.level.bounds,
                ctx.bounds.x,
                ctx.bounds.y,
                ctx.scale[0],
            ) {
                art.level.paint(painter, &card.level.to_string());
            }
            for (label, text) in art
                .resources
                .iter()
                .zip(&card.resources)
                .chain(art.stats.iter().zip(&card.stats))
                .chain(art.elements.iter().zip(&card.elements))
            {
                label.paint(painter, text);
            }
        });
        #[cfg(feature = "agent")]
        if let Some(inspection) = inspection {
            inspection.add_screen_layer(
                "status",
                &controls.inspect_frame(&resolved),
                BoundsSpace::Screen,
            );
        }
        MenuScreenResult {
            action: next_leader.map(MenuScreenAction::SelectLeader),
            ..MenuScreenResult::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use super::super::{
        gameplay::{
            CharacterStats, GameplayCatalog, LevelDefinition, PropertyDefinition, RoleDefinition,
        },
        menu_state::Pal4MenuState,
        session::Pal4Session,
    };
    use super::*;

    #[test]
    fn prepared_equipment_stats_replay_without_the_menu_shell() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let prepared = {
            let shell = test_shell(test_catalog());
            let shell = shell.inner::<Pal4MenuShell>();
            *shell.equipment_stats.borrow_mut() = UiTree::from_roots(vec![paint_region(
                LEVEL_LABEL,
                "EquipmentLevel",
                Rect {
                    x: 34.,
                    y: 42.,
                    w: 70.,
                    h: 20.,
                },
            )]);
            shell.prepare_equipment_presentation(0, 0, false)
        };
        let (recording, ui) = RecordingUiHost::create();
        let mut nodes = Vec::new();
        prepared.paint(&ui, [120., 0.], 1.2, Some(&mut nodes));
        assert!(
            nodes
                .iter()
                .any(|node| node.visible && node.name == "EquipmentLevel")
        );
        let expected = std::mem::take(&mut *recording.calls.borrow_mut());
        assert!(
            expected
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "1"))
        );
        prepared.paint(&ui, [120., 0.], 1.2, None);
        assert_eq!(*recording.calls.borrow(), expected);
    }

    #[test]
    fn prepared_inventory_list_replays_after_the_game_and_controls_are_dropped() {
        use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

        let bounds = Rect {
            x: 10.,
            y: 20.,
            w: 240.,
            h: 120.,
        };
        let (recording, ui) = RecordingUiHost::create();
        let context = MenuFrameContext {
            ui: &ui,
            origin: [50., 70.],
            scale: 1.2,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        let prepared = {
            let mut catalog = test_catalog();
            catalog.properties.insert(
                3001,
                PropertyDefinition {
                    id: 3001,
                    name: "Test herb".into(),
                    description: String::new(),
                    detail: String::new(),
                    category: 0,
                    ai_cmd_type: 0,
                    target: 0,
                    model: String::new(),
                    texture: String::new(),
                    usable_by: [true; 4],
                    usable_in_menu: true,
                    droppable: true,
                    price: 0,
                    skill_id: 0,
                },
            );
            let shell = test_shell(catalog);
            let mut list = crate::openpal4::inventory_list::InventoryList::new();
            list.update(context, bounds, 1, 1, 0, 0., false, true, false, |_| {
                (3001, 7)
            })
            .prepare_paint(shell.inner::<Pal4MenuShell>(), context, 1, 0, 3001, -1)
        };
        recording.calls.borrow_mut().clear();
        prepared.paint(&ui);
        let first = std::mem::take(&mut *recording.calls.borrow_mut());
        for expected in ["Test herb", "7"] {
            assert!(
                first
                    .iter()
                    .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == expected)),
                "missing prepared cell text {expected}"
            );
        }
        prepared.paint(&ui);
        assert_eq!(*recording.calls.borrow(), first);
    }

    fn test_catalog() -> GameplayCatalog {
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
        catalog
    }

    fn test_shell(catalog: GameplayCatalog) -> ComRc<IPal4MenuShell> {
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        session
            .borrow_mut()
            .install_catalog(Rc::new(catalog))
            .unwrap();
        Pal4MenuShell::create(Pal4MenuState::create(session))
    }

    #[test]
    fn native_menu_shell_formats_status_resources() {
        let menu = test_shell(test_catalog());
        let panel = menu.inner::<Pal4MenuShell>();
        let card = panel.prepare_status_card(0, 0);
        assert_eq!(&card.resources[..2], ["100/100", "20/20"]);
    }

    #[test]
    fn native_menu_shell_list_geometry_preserves_native_offsets() {
        let list = Rect {
            x: 10.,
            y: 20.,
            w: 300.,
            h: 200.,
        };
        let layout = InventoryListLayout::new(list);
        let (header, hit, body) = (layout.header, layout.activation, layout.paint_clip);
        let ScrollbarGeometry { up, down, .. } = layout.scrollbar(16, 0.);
        assert_eq!(
            header,
            Rect {
                x: 12.,
                y: 22.,
                w: 264.,
                h: 22.
            }
        );
        assert_eq!(
            hit,
            Rect {
                x: 12.,
                y: 48.,
                w: 266.,
                h: 174.
            }
        );
        assert_eq!(
            body,
            Rect {
                x: 12.,
                y: 48.,
                w: 266.,
                h: 170.
            }
        );
        assert_eq!(
            up,
            Rect {
                x: 278.,
                y: 20.,
                w: 32.,
                h: 24.
            }
        );
        assert_eq!(
            down,
            Rect {
                x: 278.,
                y: 197.,
                w: 32.,
                h: 23.
            }
        );
    }

    #[test]
    fn native_menu_shell_equipment_navigation_preserves_native_order() {
        assert_eq!(
            (0..6).map(Pal4MenuShell::slot_position).collect::<Vec<_>>(),
            [0, 2, 3, 1, 4, 5]
        );
        assert_eq!(
            (0..6).map(Pal4MenuShell::slot_control).collect::<Vec<_>>(),
            [0, 1, 4, 3, 2, 5]
        );
        assert_eq!(Pal4MenuShell::slot_position(-1), -1);
        assert_eq!(Pal4MenuShell::slot_control(6), -1);
    }

    #[test]
    fn native_menu_shell_top_level_route_prioritizes_help_and_modals() {
        use super::super::{
            gameplay::{CharacterStats, GameplayCatalog, LevelDefinition, RoleDefinition},
            menu_state::Pal4MenuState,
            session::Pal4Session,
        };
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
        let menu = Pal4MenuShell::create(Pal4MenuState::create(session));
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(NoInput),
        ))));
        let service = InputService::create(input.clone());
        assert_eq!(menu.route(service.clone(), 6, true, true, true), 1);
        assert_eq!(menu.route(service.clone(), 3, false, false, false), 8);
        assert_eq!(menu.route(service.clone(), 4, false, false, true), 9);
        input.borrow().tap(Key::Escape);
        assert_eq!(menu.route(service.clone(), 4, false, true, true), 2);
        assert_eq!(menu.route(service.clone(), 4, false, false, true), 3);
        assert_eq!(menu.route(service.clone(), 6, false, false, false), 4);
        assert_eq!(menu.route(service.clone(), 0, false, false, false), 5);
    }

    #[test]
    fn native_menu_shell_selection_and_hover_clamp_independently() {
        use super::super::{
            gameplay::{CharacterStats, GameplayCatalog, LevelDefinition, RoleDefinition},
            menu_state::Pal4MenuState,
            session::Pal4Session,
        };
        use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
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
        let menu = Pal4MenuShell::create(Pal4MenuState::create(session));
        assert_eq!(menu.selection(10, 3), 2);
        assert_eq!(menu.selection(-1, 3), 0);
        assert_eq!(menu.selection(0, 0), 0);
        assert_eq!(menu.hover(10, 3), -1);
        assert_eq!(menu.hover(-1, 3), -1);
        assert_eq!(menu.hover(2, 3), 2);
    }

    #[test]
    fn native_menu_shell_saved_rows_are_cleared_and_bound_checked() {
        use super::super::{
            gameplay::{CharacterStats, GameplayCatalog, LevelDefinition, RoleDefinition},
            menu_state::Pal4MenuState,
            session::Pal4Session,
        };
        use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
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
        let menu = Pal4MenuShell::create(Pal4MenuState::create(session));
        let panel = menu.inner::<Pal4MenuShell>();
        *panel.saved.borrow_mut() = (vec![12, 13], vec![4, 5], 2, 13);
        assert_eq!(menu.saved_item(3, 3), 12);
        assert_eq!(menu.saved_item(4, 3), 13);
        assert_eq!(menu.saved_item(5, 3), 0);
        assert_eq!(menu.saved_item(2, 3), 0);
        assert_eq!(menu.saved_quantity(13), 5);
        assert_eq!(menu.saved_count(), 2);
        assert_eq!(menu.saved_detail(), 13);
        menu.clear_saved();
        assert_eq!(menu.saved_count(), 0);
        assert_eq!(menu.saved_detail(), 0);
        assert_eq!(menu.saved_item(3, 3), 0);
    }

    #[test]
    fn inventory_scrollbar_preserves_pixel_steps_and_separates_gestures() {
        use radiance_scripting::services::ui_host_recording::RecordingUiHost;
        let (_, ui) = RecordingUiHost::create();
        let mut scroll = InventoryScrollbar::new();
        let list = Rect {
            x: 10.,
            y: 20.,
            w: 240.,
            h: 200.,
        };
        let offset = 50.;
        let geometry = InventoryListLayout::new(list).scrollbar(16, offset);
        let x = 228.;
        let press = |y| UiPointer::new([x, y], true, true);
        let release = |y| UiPointer {
            x,
            y,
            released: true,
            ..UiPointer::default()
        };
        let frame = |scroll: &mut InventoryScrollbar, pointer| {
            scroll.update(&ui, list, 16, offset, pointer)
        };
        let near = |actual: f32, expected: f32| assert!((actual - expected).abs() < 0.001);
        near(frame(&mut scroll, press(25.)), 50.);
        near(
            frame(&mut scroll, UiPointer::new([x, 210.], true, false)),
            50.,
        );
        assert_eq!((scroll.visuals().up, scroll.visuals().down), (2, 0));
        near(frame(&mut scroll, release(210.)), 50.);
        near(frame(&mut scroll, press(210.)), 50.);
        near(frame(&mut scroll, release(210.)), 67.4);
        near(frame(&mut scroll, press(190.)), 224.);
        near(frame(&mut scroll, release(210.)), 50.);

        let y = geometry.thumb.y + 5.;
        near(frame(&mut scroll, press(y)), 50.);
        assert!(scroll.grab.is_some());
        let moved = y + (geometry.track.h - geometry.thumb.h) * 0.25;
        near(
            frame(&mut scroll, UiPointer::new([0., moved], true, false)),
            114.5,
        );
        let final_y = y + (geometry.track.h - geometry.thumb.h) * 0.5;
        near(
            frame(
                &mut scroll,
                UiPointer {
                    x: 0.,
                    ..release(final_y)
                },
            ),
            179.,
        );
        assert!(scroll.grab.is_none());

        frame(&mut scroll, press(y));
        near(frame(&mut scroll, UiPointer::disabled()), 50.);
        assert!(scroll.grab.is_none());

        frame(&mut scroll, press(210.));
        scroll.reset();
        near(frame(&mut scroll, release(210.)), 50.);
        near(
            frame(
                &mut scroll,
                UiPointer {
                    x: 100.,
                    y: 100.,
                    wheel: -0.5,
                    ..UiPointer::default()
                },
            ),
            58.7,
        );
    }

    #[test]
    fn native_menu_shell_browse_and_state_fields() {
        use super::super::{
            gameplay::{CharacterStats, GameplayCatalog, LevelDefinition, RoleDefinition},
            menu_state::Pal4MenuState,
            session::Pal4Session,
        };
        use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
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
        let menu = Pal4MenuShell::create(Pal4MenuState::create(session));
        assert_eq!(menu.browse(1, 2, 39), 0);
        assert_eq!(menu.browse(1, 2, 41), 8);
        assert_eq!(menu.browse(2, 2, 41), 6);
        assert_eq!(menu.browse(2, 0, 40), 0);
        assert_eq!(menu.browse(2, 2, 42), 3);
        menu.set_state(3, 4);
        assert_eq!(menu.state(3), 4);
        menu.reset_state(1);
        assert_eq!(menu.state(3), -1);
        assert_eq!(menu.state(2), 0);
    }
}
