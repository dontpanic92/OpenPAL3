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
    menu_shell::{
        InventoryRowsPaint, InventoryScrollbar, InventoryScrollbarVisuals, Pal4MenuShell,
    },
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
    enabled: bool,
    scroll_visuals: InventoryScrollbarVisuals,
    pub(super) first: i32,
    pub(super) offset: f32,
    pub(super) marked: Option<i32>,
    pub(super) hovered: Option<i32>,
    pub(super) activated: bool,
}

pub(super) struct PreparedInventoryList {
    layout: InventoryListFrame,
    tree: UiTree,
    frame: UiTreeFrame,
    rows: InventoryRowsPaint,
    marked: i32,
    hovered: i32,
    scroll_visuals: InventoryScrollbarVisuals,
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
        enabled: bool,
        moved: bool,
        cell: impl FnMut(i32) -> (i32, i32),
    ) -> InventoryListUpdate {
        if !enabled {
            self.reset();
        }
        let pointer = if enabled {
            frame.pointer
        } else {
            UiPointer::disabled()
        };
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
        let activated = self.update_rows(
            frame,
            UiPointer {
                wheel: 0.,
                ..row_pointer
            },
            &layout,
            offset,
            dragging,
            enabled,
        );
        InventoryListUpdate {
            layout,
            enabled,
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
        enabled: bool,
    ) -> bool {
        for (id, r) in layout.layout.paint_bounds() {
            let node = self.tree.node_mut(id).expect("retained inventory region");
            node.rect = UiRect::new(r.x, r.y, r.w, r.h);
            node.enabled = enabled;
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
            let local = |bounds: UiRect| {
                UiRect::new(
                    (bounds.x - frame.origin[0]) / frame.scale,
                    (bounds.y - frame.origin[1]) / frame.scale,
                    bounds.width / frame.scale,
                    bounds.height / frame.scale,
                )
            };
            for node in &mut nodes {
                node.bounds = local(node.bounds);
                node.hit_bounds = node.hit_bounds.map(local);
            }
            inspector.record(nodes, layout, offset, dragging, events.iter());
        }
        pointer.released
            && events
                .iter()
                .any(|event| matches!(event, UiEvent::Clicked { .. }))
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
                collector.set_inventory_details(inspector.details(
                    layers,
                    hovered,
                    super::agent_ui_inspection::BoundsSpace::Local(frame.origin, frame.scale),
                ));
            }
        }
    }

    pub(super) fn inspection_enabled(&self) -> bool {
        self.inspector.is_some()
    }

    #[cfg(feature = "agent")]
    pub(super) fn collect_inspection(
        &self,
        frame: MenuFrameContext<'_>,
        layers: Option<&InventoryLayers>,
        collector: Option<&mut InspectionCollector<'_>>,
    ) {
        if let (Some(inspector), Some(layers), Some(collector)) =
            (&self.inspector, layers, collector)
        {
            collector.submit_inventory(|collector| {
                inspector.collect_nodes(
                    collector,
                    layers,
                    super::agent_ui_inspection::BoundsSpace::Local(frame.origin, frame.scale),
                );
            });
        }
    }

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

impl InventoryListUpdate {
    pub(super) fn prepare_paint(
        self,
        shell: &Pal4MenuShell,
        context: MenuFrameContext<'_>,
        tab: i32,
        role: i32,
        marked: i32,
        hovered: i32,
    ) -> PreparedInventoryList {
        let marked = self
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
        let rows = shell.prepare_rows(tab, role, &self.layout);
        let mut roots = self.layout.layout.paint_nodes();
        for node in &mut roots {
            node.enabled = self.enabled;
        }
        let tree = UiTree::from_roots(Vec::from(roots));
        let frame = tree.artwork_frame(context.origin, context.scale, None, None);
        PreparedInventoryList {
            layout: self.layout,
            tree,
            frame,
            rows,
            marked,
            hovered,
            scroll_visuals: self.scroll_visuals,
        }
    }
}

impl PreparedInventoryList {
    pub(super) fn paint(&self, ui: &ComRc<IUiHost>) {
        self.rows.paint(
            ui,
            &self.tree,
            &self.frame,
            &self.layout,
            self.marked,
            self.hovered,
            self.scroll_visuals,
        );
    }

    #[cfg(feature = "agent")]
    pub(super) fn inspect(&self) -> Vec<radiance::ui::UiNodeInspection> {
        self.tree.inspect_frame(&self.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::ui_host_recording::RecordingUiHost;

    #[test]
    fn disabling_the_list_cancels_capture_and_ignores_wheel() {
        let (_, ui) = RecordingUiHost::create();
        let frame = MenuFrameContext {
            ui: &ui,
            origin: [120., 60.],
            scale: 1.5,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        let bounds = Rect {
            x: 10.,
            y: 20.,
            w: 240.,
            h: 120.,
        };
        let mut list = InventoryList::new();
        let mut update = |pointer, enabled| {
            list.update(
                frame.with_pointer(pointer),
                bounds,
                2,
                20,
                0,
                0.,
                false,
                enabled,
                true,
                |index| (3501 + index, 1),
            )
        };
        let press = UiPointer::new([40., 58.], true, true);
        assert_eq!(update(press, true).marked, Some(3501));
        let held = UiPointer {
            clicked: false,
            wheel: -1.,
            ..press
        };
        let disabled = update(held, false);
        assert_eq!(disabled.offset, 0.);
        assert_eq!(disabled.hovered, None);
        let release = UiPointer {
            x: 40.,
            y: 58.,
            released: true,
            ..UiPointer::default()
        };
        assert!(!update(release, true).activated);
        update(press, true);
        assert!(update(release, true).activated);
        assert!(update(held, true).offset > 0.);
    }
}
