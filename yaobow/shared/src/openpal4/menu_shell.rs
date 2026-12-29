use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{ControlKind, UiEvent, UiNode, UiPointer, UiRect, UiTree, UiVisual},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::build_ui_tree;

#[cfg(feature = "agent")]
use super::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use super::{
    comdef::{IPal4MenuShell, IPal4MenuShellImpl, IPal4MenuState},
    game_menu::menu_toolbar::TAB_NAMES,
    inventory_layout::{
        InventoryListFrame, InventoryListLayout, ScrollbarGeometry, legacy_text_cells,
    },
    menu_preview::PreviewGesture,
    native_ui::{
        ArtworkBindings, ListChrome, MenuFrameContext, MenuScreenAction, MenuScreenResult,
        NativeLayout, Rect, Sprite, bitmap_level, hit_button,
    },
    ui_action::ui_action,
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
const ELEMENTS: [&str; 5] = [
    "RoleWater",
    "RoleFire",
    "RoleThunder",
    "RoleWind",
    "RoleDust",
];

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
    status_controls: RefCell<UiTree>,
    legacy_status_down: Cell<bool>,
    property_rows: RefCell<(ListChrome, [Sprite; 2])>,
    equipment_rows: RefCell<(ListChrome, [Sprite; 2])>,
    property_list: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    equipment_list: RefCell<Option<ComRc<IUiLayoutHandle>>>,
    equipment_portraits: RefCell<Vec<Sprite>>,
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
            preview: RefCell::default(),
            saved: RefCell::new((Vec::new(), Vec::new(), 0, 0)),
            scroll: RefCell::new(InventoryScrollbar::new()),
            state: RefCell::new([0, -1, 0, -1, 0, 0, 0, 0]),
        })
    }

    fn equipment_art(&self) -> NativeLayout {
        NativeLayout(self.equipment_list.borrow().clone())
    }

    fn art(&self) -> NativeLayout {
        NativeLayout(self.status.borrow().clone())
    }

    fn label(&self, ui: &ComRc<IUiHost>, name: &str, text: &str, ox: f32, oy: f32, scale: f32) {
        let art = self.art();
        let rect = art.rect(name);
        if rect.w <= 0. || rect.h <= 0. {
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
            (rect.w - width).max(0.)
        } else if alignment == "HorzCentred" {
            ((rect.w - width) / 2.).max(0.)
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
            ox + rect.x * scale,
            oy + rect.y * scale,
            ox + (rect.x + rect.w) * scale,
            oy + (rect.y + rect.h) * scale,
            ui_action(move || {
                paint_ui.text_at_native(
                    font,
                    ox + (rect.x + offset) * scale,
                    oy + rect.y * scale,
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

    fn resource(&self, role: i32, current: i32, max: i32) -> String {
        format!(
            "{}/{}",
            self.game.member_value(role, current),
            self.game.member_value(role, max)
        )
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

    fn paint_item_cells(
        &self,
        ui: &ComRc<IUiHost>,
        tab: i32,
        role: i32,
        id: i32,
        quantity: i32,
        origin: [f32; 2],
        scale: f32,
        cells: [Rect; 2],
    ) {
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
        let [ox, oy] = origin;
        let name = self.game.item_name(id).to_owned();
        for (bounds, text) in cells.into_iter().zip([name, value]) {
            let paint_ui = ui.clone();
            ui.clip_rect(
                ox + bounds.x * scale,
                oy + bounds.y * scale,
                ox + (bounds.x + bounds.w) * scale,
                oy + (bounds.y + bounds.h) * scale,
                ui_action(move || {
                    paint_ui.text_at_native(
                        1,
                        ox + (bounds.x + 7.) * scale,
                        oy + (bounds.y + 6.) * scale,
                        13. * scale,
                        0.,
                        0.,
                        gray,
                        gray,
                        gray,
                        1.,
                        &text,
                    )
                }),
            );
        }
    }

    pub(super) fn paint_rows(
        &self,
        ui: &ComRc<IUiHost>,
        tab: i32,
        ox: f32,
        oy: f32,
        scale: f32,
        frame: InventoryListFrame,
        selected: i32,
        hovered: i32,
        scroll_visuals: InventoryScrollbarVisuals,
        role: i32,
    ) {
        let (chrome, headers) = if tab == 1 {
            self.property_rows.borrow().clone()
        } else {
            self.equipment_rows.borrow().clone()
        };
        let InventoryListFrame {
            layout,
            scrollbar,
            rows,
            ..
        } = frame;
        let list = layout.bounds;
        let header = layout.header;
        let body = layout.paint_clip;
        let column0 =
            ui.pixel_aligned_native(list.w * scale * if tab == 1 { 0.5 } else { 0.6 }) / scale;
        let column1 =
            ui.pixel_aligned_native(list.w * scale * if tab == 1 { 0.4 } else { 0.35 }) / scale;
        let paint_ui = ui.clone();
        let header_col_sep = chrome.col_sep.clone();
        ui.clip_rect(
            ox + header.x * scale,
            oy + header.y * scale,
            ox + (header.x + header.w) * scale,
            oy + (header.y + header.h) * scale,
            ui_action(move || {
                let mut seg = header.x;
                for (i, width) in [column0, column1].iter().enumerate() {
                    header_col_sep.draw(
                        &paint_ui,
                        Rect {
                            x: seg + width - 2.,
                            y: header.y,
                            w: 2.,
                            h: header.h,
                        },
                        ox,
                        oy,
                        scale,
                    );
                    headers[i].draw(
                        &paint_ui,
                        Rect {
                            x: seg + (width - 42.) * 0.5,
                            y: header.y + 2.5,
                            w: 37.,
                            h: 17.,
                        },
                        ox,
                        oy,
                        scale,
                    );
                    seg += width;
                }
            }),
        );
        chrome.row_sep.draw(
            ui,
            Rect {
                x: body.x,
                y: body.y - 4.,
                w: body.w,
                h: 4.,
            },
            ox,
            oy,
            scale,
        );
        let paint_ui = ui.clone();
        let body_chrome = chrome.clone();
        let shell = ComRc::<IPal4MenuShell>::from_self(self);
        ui.clip_rect(
            ox + body.x * scale,
            oy + body.y * scale,
            ox + (body.x + body.w) * scale,
            oy + (body.y + body.h) * scale,
            ui_action(move || {
                let mut edge = body.x - 2.;
                for width in [column0, column1] {
                    edge += width;
                    body_chrome.col_sep.draw(
                        &paint_ui,
                        Rect {
                            x: edge,
                            y: body.y,
                            w: 2.,
                            h: body.h,
                        },
                        ox,
                        oy,
                        scale,
                    );
                }
                for row in &rows {
                    body_chrome.row_sep.draw(
                        &paint_ui,
                        Rect {
                            x: body.x,
                            y: row.separator_y,
                            w: body.w,
                            h: 4.,
                        },
                        ox,
                        oy,
                        scale,
                    );
                }
                for row in &rows {
                    let r = row.paint;
                    if selected == row.index {
                        body_chrome.selection.draw(&paint_ui, r, ox, oy, scale);
                    }
                    if hovered == row.index {
                        body_chrome.hover.draw(&paint_ui, r, ox, oy, scale);
                    }
                    if let Some((id, quantity)) = row.cell.filter(|cell| cell.0 > 0) {
                        shell.inner::<Pal4MenuShell>().paint_item_cells(
                            &paint_ui,
                            tab,
                            role,
                            id,
                            quantity,
                            [ox, oy],
                            scale,
                            row.text_cells([column0, column1]),
                        );
                    }
                }
            }),
        );
        let ScrollbarGeometry {
            up,
            down: bottom,
            track,
            thumb,
            ..
        } = scrollbar;
        chrome.track.draw(ui, track, ox, oy, scale);
        chrome.up[scroll_visuals.up].draw(ui, up, ox, oy, scale);
        chrome.down[scroll_visuals.down].draw(ui, bottom, ox, oy, scale);
        chrome.draw_thumb(
            ui,
            thumb,
            2.,
            scroll_visuals.thumb_highlighted,
            ox,
            oy,
            scale,
        );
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

    pub(super) fn paint_retained_art(
        &self,
        frame: MenuFrameContext<'_>,
        layout: &ComRc<IUiLayoutHandle>,
        kind: i32,
        controls: (&UiTree, &radiance::ui::UiTreeFrame),
    ) {
        self.draw_menu_art(
            frame.ui,
            layout,
            kind,
            0,
            -1,
            0,
            -1,
            -1,
            frame.origin,
            frame.scale,
            frame.clock,
            Some(controls),
            UiPointer::disabled(),
        );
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
        controls: Option<(&UiTree, &radiance::ui::UiTreeFrame)>,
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
        let mut retained;
        let mut legacy;
        let (tree, bindings) = if let Some((controls, frame)) = controls {
            retained = self.retained_art.borrow_mut();
            let (tree, bindings) = retained
                .get_mut(&kind)
                .expect("installed retained menu artwork");
            (tree, Some((bindings, controls, frame)))
        } else {
            legacy = self.trees.borrow_mut();
            let layout_key = &**layout as *const IUiLayoutHandle as usize;
            let entry = legacy
                .entry(kind)
                .or_insert_with(|| (layout_key, build_ui_tree(layout)));
            if entry.0 != layout_key {
                *entry = (layout_key, build_ui_tree(layout));
            }
            (&mut entry.1, None)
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
            } else if kind == 2
                && (name == "StaticRoleName" || (0..4).any(|i| name == format!("ImgRole{i}")))
            {
                visible = false;
            } else if kind == 1
                && [
                    "PropertyText",
                    "PropertyLeftArrowButton",
                    "PropertyRightArrowButton",
                ]
                .contains(&name)
            {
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
            if controls.is_none() && kind == 2 {
                for control in 0..6 {
                    if name == format!("ImageRoleEquip{}", control + 1) {
                        enabled = self.equipment_enabled(role, control);
                        slot_hover = focus >= 0 && highlight == control;
                    }
                }
            }
            if controls.is_none() && kind == 4 {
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
            if controls.is_none() && matches!(kind, 1 | 2) {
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
        if let Some((bindings, controls, frame)) = bindings {
            bindings.paint(tree, ui, origin, scale, controls, frame);
        } else if kind == 0 {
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
            None,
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
        self.paint_item_cells(
            &ui,
            tab,
            role,
            id,
            quantity,
            [ox, oy],
            scale,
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
        let art = self.equipment_art();
        let level = self.game.member_value(role, 0);
        let required = self.game.equipment_level_limit(role, detail);
        let ineligible = detail > 0 && (required <= 0 || level < required);
        if let Some(sprite) = usize::try_from(role)
            .ok()
            .and_then(|i| self.equipment_portraits.borrow().get(i).cloned())
        {
            let color = if ineligible {
                [147. / 255., 185. / 255., 222. / 255.]
            } else {
                [1., 1., 1.]
            };
            sprite.draw_tinted(
                &ui,
                art.rect(&format!("ImgRole{role}")),
                ox,
                oy,
                scale,
                color,
            );
        }
        if !bitmap_level(
            &self.levels.borrow(),
            &ui,
            level,
            art.rect("StaticLevel"),
            ox,
            oy,
            scale,
        ) {
            let rect = art.rect("StaticLevel");
            if rect.w > 0. && rect.h > 0. {
                let paint_ui = ui.clone();
                let text = level.to_string();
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
                            0.,
                            0.,
                            0.,
                            1.,
                            &text,
                        )
                    }),
                );
            }
        }
        for i in 0..10 {
            let field = if i < 5 { i + 5 } else { i + 6 };
            let delta = if retained {
                0
            } else {
                self.game.equipment_comparison_delta(role, detail, field)
            };
            let name = format!("StaticAttr{}", i + 1);
            let rect = art.rect(&name);
            if rect.w <= 0. || rect.h <= 0. {
                continue;
            }
            let base = format!(" {}", self.game.member_value(role, field));
            let paint_ui = ui.clone();
            let size = 13. * scale;
            ui.clip_rect(
                ox + rect.x * scale,
                oy + rect.y * scale,
                ox + (rect.x + rect.w) * scale,
                oy + (rect.y + rect.h) * scale,
                ui_action(move || {
                    paint_ui.text_at_native(
                        0,
                        ox + rect.x * scale,
                        oy + rect.y * scale,
                        size,
                        0.,
                        0.,
                        0.,
                        0.,
                        0.,
                        1.,
                        &base,
                    );
                    if delta != 0 {
                        let positive = delta > 0;
                        let text = if positive {
                            format!("+{delta}")
                        } else {
                            delta.to_string()
                        };
                        let x = ox + rect.x * scale + paint_ui.text_width_native(0, size, &base);
                        let color = if positive {
                            [20. / 255., 84. / 255., 208. / 255.]
                        } else {
                            [204. / 255., 48. / 255., 0.]
                        };
                        paint_ui.text_at_native(
                            0,
                            x,
                            oy + rect.y * scale,
                            size,
                            0.,
                            0.,
                            color[0],
                            color[1],
                            color[2],
                            1.,
                            &text,
                        );
                    }
                }),
            );
        }
        let slots = [
            "ImageRoleEquip1",
            "ImageRoleEquip4",
            "ImageRoleEquip2",
            "ImageRoleEquip3",
            "ImageRoleEquip5",
            "ImageRoleEquip6",
        ];
        for (i, slot) in slots.iter().enumerate() {
            let id = self.game.equipped_item(role, i as i32);
            if id <= 0 {
                continue;
            }
            let r = art.rect(slot);
            if r.w <= 24. || r.h <= 4. {
                continue;
            }
            let text = self.game.item_name(id).to_owned();
            let paint_ui = ui.clone();
            let rect = Rect {
                x: r.x + 24.,
                y: r.y + 4.,
                w: r.w - 24.,
                h: r.h - 4.,
            };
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
                        0.,
                        0.,
                        0.,
                        1.,
                        &text,
                    )
                }),
            );
        }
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
            self.paint_rows(
                &ui,
                tab,
                ox,
                oy,
                scale,
                frame,
                selected,
                hovered,
                self.scroll.borrow().visuals(),
                0,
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
        *self.status_controls.borrow_mut() = UiTree::from_roots(
            (0..ROLES.len())
                .map(|role| {
                    let name = format!("RolePanel{}", role + 1);
                    hit_button(role as u32, &name, art.rect(&name))
                })
                .collect(),
        );
        self.legacy_status_down.set(false);
        *self.glows.borrow_mut() = glows;
        *self.names.borrow_mut() = names;
        *self.levels.borrow_mut() = equipment_art.bitmap_font("Level_font");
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
        let Some(yaw) = self.preview.borrow_mut().update(frame, id, area) else {
            return 0;
        };
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            ..
        } = frame;
        let texture = self
            .game
            .preview_texture(id, area.w * scale, area.h * scale, yaw);
        if texture != 0 {
            let paint_ui = ui.clone();
            let [x0, y0, x1, y1] = [
                ox + area.x * scale,
                oy + area.y * scale,
                ox + (area.x + area.w) * scale,
                oy + (area.y + area.h) * scale,
            ];
            ui.clip_rect(
                x0,
                y0,
                x1,
                y1,
                ui_action(move || paint_ui.image_rect(texture, x0, y0, x1, y1, 0., 0., 1., 1.)),
            );
        }
        texture
    }

    pub(super) fn paint_status_screen(
        &self,
        context: MenuFrameContext<'_>,
        #[cfg(feature = "agent")] inspection: Option<&mut InspectionCollector<'_>>,
    ) -> MenuScreenResult {
        let MenuFrameContext {
            ui,
            origin: [ox, oy],
            scale,
            pointer,
            ..
        } = context;
        let art = self.art();
        if art.0.is_none() {
            return MenuScreenResult::default();
        }
        let leader = self.game.leader();
        let mut controls = self.status_controls.borrow_mut();
        for node in controls.roots_mut() {
            let present = self.game.member_present(node.id as i32);
            node.visible = present && node.rect.width > 0. && node.rect.height > 0.;
            node.set_selected(present && node.id as i32 == leader);
        }
        let (resolved, events) = controls.update_frame(ui, [0.; 2], [1.; 2], pointer, None);
        let next_leader = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, .. } if pointer.released && id as i32 != leader => {
                Some(id as i32)
            }
            _ => None,
        });
        let glows = self.glows.borrow();
        let names = self.names.borrow();
        let levels = self.levels.borrow();
        for node in controls.roots() {
            let role = node.id as i32;
            if !self.game.member_present(role) {
                continue;
            }
            let suffix = (role + 1).to_string();
            let control = resolved.root_control_state(node);
            let state = if control.selected {
                2
            } else if control.hovered {
                1
            } else {
                0
            };
            if state > 0 && glows.len() == 2 {
                glows[state - 1].draw(ui, art.rect(&format!("baise{suffix}")), ox, oy, scale);
            }
            if let Some(sprite) = names.get(state * 4 + role as usize) {
                sprite.draw(ui, art.rect(&format!("RoleName{suffix}")), ox, oy, scale);
            }
            let level = self.game.member_value(role, 0);
            if !bitmap_level(
                &levels,
                ui,
                level,
                art.rect(&format!("RoleLevel{suffix}")),
                ox,
                oy,
                scale,
            ) {
                self.label(
                    ui,
                    &format!("RoleLevel{suffix}"),
                    &level.to_string(),
                    ox,
                    oy,
                    scale,
                );
            }
            self.label(
                ui,
                &format!("jing{suffix}"),
                &self.resource(role, 1, 2),
                ox,
                oy,
                scale,
            );
            self.label(
                ui,
                &format!("shen{suffix}"),
                &self.resource(role, 3, 4),
                ox,
                oy,
                scale,
            );
            self.label(
                ui,
                &format!("qi{suffix}"),
                &self.resource(role, 16, 17),
                ox,
                oy,
                scale,
            );
            for (i, label) in ["武 ", "防 ", "速 ", "运 "].iter().enumerate() {
                let mut value = format!("{label}{}", self.game.member_value(role, 5 + i as i32));
                if i == 3 {
                    value.push_str(&format!("  灵 {}", self.game.member_value(role, 9)));
                }
                self.label(
                    ui,
                    &format!("RoleInfo{suffix}_{}", i + 1),
                    &value,
                    ox,
                    oy,
                    scale,
                );
            }
            for (i, name) in ELEMENTS.iter().enumerate() {
                self.label(
                    ui,
                    &format!("{name}{suffix}"),
                    &self.game.member_value(role, 11 + i as i32).to_string(),
                    ox,
                    oy,
                    scale,
                );
            }
        }
        #[cfg(feature = "agent")]
        if let Some(inspection) = inspection {
            inspection.add_screen_layer(
                "status",
                &controls.inspect_frame(&resolved),
                BoundsSpace::MenuLocal,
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
        gameplay::{CharacterStats, GameplayCatalog, LevelDefinition, RoleDefinition},
        menu_state::Pal4MenuState,
        session::Pal4Session,
    };
    use super::*;

    #[test]
    fn native_menu_shell_formats_status_resources() {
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
        let menu = Pal4MenuShell::create(game);
        let panel = menu.inner::<Pal4MenuShell>();
        assert_eq!(panel.resource(0, 1, 2), "100/100");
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
