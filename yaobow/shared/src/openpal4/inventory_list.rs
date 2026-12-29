use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{
        ControlKind, UiBoundList, UiEvent, UiLayeredPointer, UiNode, UiPointer, UiRect, UiTree,
        UiTreeFrame,
    },
};

use super::{
    inventory_layout::{InventoryListFrame, InventoryListLayout},
    menu_shell::{InventoryScrollbar, InventoryScrollbarVisuals, Pal4MenuShell},
    native_ui::{MenuFrameContext, Rect},
};

mod inspector;
#[cfg(feature = "agent")]
use super::agent_ui_inspection::InspectionCollector;
use inspector::InventoryInspector;
pub(super) use inspector::InventoryLayers;
const FIRST_ROW_CONTROL: u32 = 1;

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
    frame: UiTreeFrame,
    scroll_visuals: InventoryScrollbarVisuals,
    pub(super) first: i32,
    pub(super) offset: f32,
    pub(super) marked: Option<i32>,
    pub(super) hovered: Option<i32>,
    pub(super) activated: bool,
}

impl InventoryList {
    pub(super) fn new() -> Self {
        let overlay = std::env::var_os("YAOBOW_UI_INSPECT").is_some_and(|value| value == "1");
        let controls = FIRST_ROW_CONTROL..FIRST_ROW_CONTROL + 8;
        let mut roots = InventoryListLayout::new(Rect::default()).paint_nodes();
        roots[1].children = controls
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
            .collect();
        let tree = UiTree::from_roots(Vec::from(roots));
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
        frame: MenuFrameContext<'_>,
        list: Rect,
        tab: i32,
        count: i32,
        first: i32,
        offset: f32,
        frozen_window: bool,
        moved: bool,
        cell: impl FnMut(i32) -> (i32, i32),
    ) -> InventoryListUpdate {
        let pointer = frame.pointer;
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
                .update_prepared(frame.ui, geometry, offset, scrollbar_pointer, wheel);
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
        let (resolved, activated) = self.update_rows(
            frame,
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
            frame: resolved,
            scroll_visuals: self.scrollbar.visuals(),
            first,
            offset,
            marked,
            hovered,
            activated,
        }
    }

    fn update_rows(
        &mut self,
        frame: MenuFrameContext<'_>,
        pointer: UiPointer,
        layout: &InventoryListFrame,
        offset: f32,
        dragging: bool,
    ) -> (UiTreeFrame, bool) {
        for (id, r) in layout.layout.paint_bounds() {
            self.tree
                .node_mut(id)
                .expect("retained inventory region")
                .rect = UiRect::new(r.x, r.y, r.w, r.h);
        }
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
                let bounds = bounds.relative_to(layout.layout.paint_clip);
                node.rect = UiRect::new(bounds.x, bounds.y, bounds.w, bounds.h);
                node.visible = node.rect.width > 0. && node.rect.height > 0.;
                Some(id as u64)
            },
        );
        // Native highlights follow the marked and keyboard-hovered rows, not
        // UiTree's pointer hover. Paint uses the same prepared layout instead.
        let pointer = frame.with_pointer(pointer).screen_pointer();
        let (resolved, events) =
            self.tree
                .update_frame(frame.ui, frame.origin, [frame.scale; 2], pointer, None);
        if let Some(inspector) = &mut self.inspector {
            let mut nodes = self.tree.inspect_input_frame(&resolved);
            for node in &mut nodes {
                let bounds = &mut node.bounds;
                bounds.x = (bounds.x - frame.origin[0]) / frame.scale;
                bounds.y = (bounds.y - frame.origin[1]) / frame.scale;
                bounds.width /= frame.scale;
                bounds.height /= frame.scale;
            }
            inspector.record(nodes, layout, offset, dragging, events.iter());
        }
        let activated = pointer.released
            && events
                .iter()
                .any(|event| matches!(event, UiEvent::Clicked { .. }));
        (resolved, activated)
    }

    pub(super) fn finish_inspection(
        &mut self,
        frame: MenuFrameContext<'_>,
        hovered: i32,
        layers: &InventoryLayers,
        #[cfg(feature = "agent")] collector: Option<&mut InspectionCollector<'_>>,
    ) {
        if let Some(inspector) = &mut self.inspector {
            inspector.record_modal(layers.input_blocker);
            if self.overlay {
                inspector.paint(frame.ui, frame.origin, frame.scale, hovered, layers);
            }
            #[cfg(feature = "agent")]
            if let Some(collector) = collector {
                inspector.collect(collector, layers, hovered);
            }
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

impl InventoryList {
    pub(super) fn paint(
        &self,
        update: InventoryListUpdate,
        shell: &Pal4MenuShell,
        ui: &ComRc<IUiHost>,
        tab: i32,
        role: i32,
        marked: i32,
        hovered: i32,
    ) {
        let marked_index = update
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
        shell.prepare_rows(tab, role, &update.layout).paint(
            ui,
            &self.tree,
            &update.frame,
            &update.layout,
            marked_index,
            hovered,
            update.scroll_visuals,
        );
    }
}
