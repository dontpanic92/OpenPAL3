use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiBoundList, UiEvent, UiLayeredPointer, UiNode, UiPointer, UiRect, UiSurface,
        UiTree,
    },
};

use super::{
    inventory_layout::{InventoryListFrame, InventoryListLayout},
    menu_shell::{InventoryScrollbar, Pal4MenuShell},
    native_ui::Rect,
};

#[cfg(feature = "agent")]
mod agent_inspection;
mod inspector;
#[cfg(feature = "agent")]
pub(super) use agent_inspection::AgentUiInspection;
use inspector::InventoryInspector;
pub(super) use inspector::InventoryLayers;

pub(super) struct InventoryList {
    tree: UiTree,
    rows: UiBoundList,
    scrollbar: InventoryScrollbar,
    pointer: UiLayeredPointer,
    inspector: Option<InventoryInspector>,
    overlay: bool,
}

pub(super) struct InventoryListUpdate {
    layout: InventoryListFrame,
    pointer: UiPointer,
    dragging: bool,
    pub(super) first: i32,
    pub(super) offset: f32,
    pub(super) marked: Option<i32>,
    pub(super) hovered: Option<i32>,
    pub(super) activated: bool,
}

impl InventoryList {
    pub(super) fn new() -> Self {
        let overlay = std::env::var_os("YAOBOW_UI_INSPECT").is_some_and(|value| value == "1");
        let controls = 1..=8;
        let tree = UiTree::from_roots(
            controls
                .clone()
                .map(|id| {
                    UiNode::new(
                        id,
                        "InventoryRow",
                        UiRect::default(),
                        ControlKind::Button {
                            selected: false,
                            hover_sound: None,
                            click_sound: None,
                        },
                    )
                })
                .collect(),
        );
        Self {
            tree,
            rows: UiBoundList::new(controls),
            scrollbar: InventoryScrollbar::new(),
            pointer: UiLayeredPointer::default(),
            inspector: overlay.then(InventoryInspector::default),
            overlay,
        }
    }

    pub(super) fn reset(&mut self) {
        self.tree.reset_pointer();
        self.scrollbar.reset();
        self.pointer = UiLayeredPointer::default();
    }

    pub(super) fn update(
        &mut self,
        surface: &dyn UiSurface,
        list: Rect,
        pointer: UiPointer,
        tab: i32,
        count: i32,
        first: i32,
        offset: f32,
        frozen_window: bool,
        moved: bool,
        cell: impl FnMut(i32) -> (i32, i32),
    ) -> InventoryListUpdate {
        let layout = InventoryListLayout::new(list);
        let geometry = layout.scrollbar(count, offset);
        let over_scrollbar = geometry.contains(pointer.x, pointer.y);
        let (row_pointer, scrollbar_pointer) = self.pointer.route(pointer, over_scrollbar);
        // Wheel input scrolls the entire list, even while a row owns the press.
        // Rebind before that row can activate on release.
        let wheel = if layout.bounds.contains(pointer.x, pointer.y) {
            pointer.wheel
        } else {
            0.
        };
        let offset =
            self.scrollbar
                .update_prepared(surface, geometry, offset, scrollbar_pointer, wheel);
        let (first, offset) = if frozen_window {
            (first, offset)
        } else {
            layout.scroll_window(count, offset)
        };
        let page = if tab == 2 { 4 } else { 6 };
        let end = (first + page + 2).min(count);
        let layout = layout.prepare(first, end, count, offset, (first..end).map(cell));
        let dragging = self.scrollbar.dragging();
        let over = layout.layout.hover.contains(row_pointer.x, row_pointer.y);
        let pointed = if over && (moved || row_pointer.clicked) {
            layout
                .pointed_row(row_pointer.x, row_pointer.y)
                .and_then(|row| {
                    row.cell
                        .filter(|&(id, _)| id > 0)
                        .map(|(id, _)| (row.index, id))
                })
        } else {
            None
        };
        let marked = (over && row_pointer.clicked).then(|| pointed.map_or(0, |(_, id)| id));
        let hovered = if moved {
            pointed.map(|(index, _)| index)
        } else {
            None
        };
        let activated = self.update_rows(
            surface,
            UiPointer {
                wheel: 0.,
                ..row_pointer
            },
            &layout,
            offset,
            dragging,
        );
        InventoryListUpdate {
            layout,
            pointer: scrollbar_pointer,
            dragging,
            first,
            offset,
            marked,
            hovered,
            activated,
        }
    }

    fn update_rows(
        &mut self,
        surface: &dyn UiSurface,
        pointer: UiPointer,
        layout: &InventoryListFrame,
        offset: f32,
        dragging: bool,
    ) -> bool {
        let first = layout.first as usize;
        self.rows.bind_range(
            &mut self.tree,
            first..first + layout.rows.len(),
            |tree, row| {
                let node = tree.node_mut(row.control).expect("retained inventory row");
                let Some((bounds, id)) = layout.rows.get(row.index).and_then(|row| {
                    row.cell
                        .filter(|&(id, _)| id > 0)
                        .map(|(id, _)| (row.activation, id))
                }) else {
                    node.visible = false;
                    return None;
                };
                node.rect = UiRect::new(bounds.x, bounds.y, bounds.w, bounds.h);
                node.visible = node.rect.width > 0. && node.rect.height > 0.;
                Some(id as u64)
            },
        );
        // Native highlights follow the marked and keyboard-hovered rows, not
        // UiTree's pointer hover. Paint uses the same prepared layout instead.
        let (frame, events) = self
            .tree
            .update_frame(surface, [0.; 2], [1.; 2], pointer, None);
        if let Some(inspector) = &mut self.inspector {
            inspector.record(
                self.tree.inspect_frame(&frame),
                layout,
                offset,
                dragging,
                events.iter(),
            );
        }
        pointer.released
            && events
                .iter()
                .any(|event| matches!(event, UiEvent::Clicked { .. }))
    }

    pub(super) fn paint_inspector(
        &self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        hovered: i32,
        layers: &InventoryLayers,
    ) {
        if self.overlay
            && let Some(inspector) = &self.inspector
        {
            inspector.paint(surface, origin, scale, hovered, layers);
        }
    }

    pub(super) fn inspection_enabled(&self) -> bool {
        self.inspector.is_some()
    }

    #[cfg(test)]
    pub(super) fn overlay_enabled(&self) -> bool {
        self.overlay
    }

    #[cfg(feature = "agent")]
    pub(super) fn enable_inspection(&mut self) {
        self.inspector.get_or_insert_default();
    }

    #[cfg(feature = "agent")]
    pub(super) fn publish_inspection(
        &self,
        agent: &mut AgentUiInspection,
        layers: &InventoryLayers,
        surface: &dyn UiSurface,
        tab: i32,
        portable: bool,
        origin: [f32; 2],
        scale: f32,
        hovered: i32,
    ) {
        if let Some(inspector) = &self.inspector {
            agent.publish(
                inspector.snapshot(layers, tab, portable, origin, scale, hovered),
                surface,
            );
        }
    }

    pub(super) fn inspect_event(&mut self, event: impl FnOnce() -> String) {
        if let Some(inspector) = &mut self.inspector {
            inspector.push_event(event());
        }
    }

    pub(super) fn inspect_modal(&mut self, modal: Option<&'static str>) {
        if let Some(inspector) = &mut self.inspector {
            inspector.record_modal(modal);
        }
    }
}

impl InventoryListUpdate {
    pub(super) fn paint(
        self,
        shell: &Pal4MenuShell,
        ui: &ComRc<IUiHost>,
        tab: i32,
        role: i32,
        origin: [f32; 2],
        scale: f32,
        marked: i32,
        hovered: i32,
    ) {
        let marked_index = self
            .layout
            .rows
            .iter()
            .rev()
            .find_map(|row| {
                row.cell
                    .filter(|&(id, _)| id > 0 && id == marked)
                    .map(|_| row.index)
            })
            .unwrap_or(-1);
        shell.paint_rows(
            ui,
            tab,
            origin[0],
            origin[1],
            scale,
            self.pointer.x,
            self.pointer.y,
            self.pointer.down,
            self.layout,
            marked_index,
            hovered,
            self.dragging,
            role,
        );
    }
}
