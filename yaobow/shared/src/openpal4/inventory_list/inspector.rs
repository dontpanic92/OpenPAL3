use std::collections::VecDeque;

use radiance::ui::{UiEvent, UiNodeInspection, UiRect, UiSurface};

use super::{FIRST_ROW_CONTROL, InventoryListFrame};
#[cfg(feature = "agent")]
use crate::openpal4::agent_ui_inspection::{BoundsSpace, InspectionCollector, InventoryDetails};
use crate::openpal4::native_ui::Rect;

const EVENT_LIMIT: usize = 5;

#[derive(Default)]
pub(in crate::openpal4) struct InventoryLayers {
    pub(in crate::openpal4) toolbar: Vec<UiNodeInspection>,
    pub(in crate::openpal4) controls: Vec<UiNodeInspection>,
    pub(in crate::openpal4) category_title: Vec<UiNodeInspection>,
    pub(in crate::openpal4) role_name: Vec<UiNodeInspection>,
    pub(in crate::openpal4) details: Vec<UiNodeInspection>,
    pub(in crate::openpal4) equipment_stats: Vec<UiNodeInspection>,
    pub(in crate::openpal4) preview: Vec<UiNodeInspection>,
    pub(in crate::openpal4) modal: Option<(&'static str, Vec<UiNodeInspection>)>,
    pub(in crate::openpal4) input_blocker: Option<&'static str>,
    pub(in crate::openpal4) equipment_focus: Option<i32>,
    pub(in crate::openpal4) details_item: Option<i32>,
    pub(in crate::openpal4) preview_item: Option<i32>,
}

#[derive(Default)]
pub(super) struct InventoryInspector {
    nodes: Vec<UiNodeInspection>,
    rows: Vec<(i32, Rect)>,
    bounds: Rect,
    hover: Rect,
    activation: Rect,
    paint_clip: Rect,
    thumb: Rect,
    offset: Option<f32>,
    limit: f32,
    dragging: bool,
    events: VecDeque<String>,
    last_modal: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::inventory_layout::InventoryListLayout;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn row_identity_ignores_inserted_regions_and_traversal_order() {
        use crate::openpal4::native_ui::{hit_button, paint_region};
        use radiance::ui::UiTree;

        let layout = InventoryListLayout::new(Rect {
            x: 10.,
            y: 20.,
            w: 210.,
            h: 110.,
        });
        let prepared = layout.prepare(5, 7, 8, 135., [(3001, 1), (3002, 1)]);
        let tree = UiTree::from_roots(vec![
            paint_region(0, "InventoryListContent", layout.paint_clip),
            hit_button(
                FIRST_ROW_CONTROL + 1,
                "InventoryRow",
                prepared.rows[1].activation,
            ),
            hit_button(
                FIRST_ROW_CONTROL,
                "InventoryRow",
                prepared.rows[0].activation,
            ),
        ]);
        let nodes = tree.inspect_frame(&tree.artwork_frame([0.; 2], 1., None, None));
        let mut inspector = InventoryInspector::default();
        inspector.record(nodes, &prepared, 135., false, std::iter::empty());
        assert_eq!(inspector.row_for(&inspector.nodes[0]), None);
        assert_eq!(
            inspector.row_for(&inspector.nodes[1]),
            Some((6, prepared.rows[1].hover))
        );
        assert_eq!(
            inspector.row_for(&inspector.nodes[2]),
            Some((5, prepared.rows[0].hover))
        );
    }

    #[test]
    fn overlay_uses_prepared_geometry_and_keeps_event_history_bounded() {
        let layout = InventoryListLayout::new(Rect {
            x: 10.,
            y: 20.,
            w: 210.,
            h: 110.,
        });
        let prepared = layout.prepare(0, 1, 8, 5., [(3001, 1)].into_iter());
        let mut inspector = InventoryInspector::default();
        for offset in 0..12 {
            inspector.record(
                Vec::new(),
                &prepared,
                offset as f32,
                false,
                std::iter::empty(),
            );
        }
        assert_eq!(inspector.events.len(), EVENT_LIMIT);
        assert_eq!(inspector.events.back().unwrap(), "scroll 10.00 -> 11.00");
        let (recording, ui) = RecordingUiHost::create();
        inspector.paint(&ui, [100., 50.], 1.5, 0, &InventoryLayers::default());
        let calls = recording.calls.borrow();
        for (bounds, color) in [
            (layout.hover, [0.2, 0.9, 1.]),
            (layout.activation, [1., 0.7, 0.2]),
            (layout.paint_clip, [0.8, 0.5, 1.]),
        ] {
            assert!(calls.iter().any(|call| matches!(call,
                UiCall::FillRect { x0, y0, x1, r, g, b, .. }
                if [*x0, *y0, *x1] == [
                    100. + bounds.x * 1.5,
                    50. + bounds.y * 1.5,
                    100. + (bounds.x + bounds.w) * 1.5,
                ] && [*r, *g, *b] == color
            )));
        }
    }
}

impl InventoryInspector {
    fn row_for(&self, node: &UiNodeInspection) -> Option<(i32, Rect)> {
        if !node.interactive {
            return None;
        }
        let slot = node.id.checked_sub(FIRST_ROW_CONTROL)?;
        self.rows.get(slot as usize).copied()
    }

    #[cfg(feature = "agent")]
    pub(super) fn collect(
        &self,
        collector: &mut InspectionCollector<'_>,
        layers: &InventoryLayers,
        hovered: i32,
    ) {
        let ui_rect = |r: Rect| UiRect::new(r.x, r.y, r.w, r.h);
        for node in self.nodes.iter().filter(|node| node.interactive) {
            collector.add_inventory_row(
                node,
                self.row_for(node).map(|(row, hover)| (row, ui_rect(hover))),
            );
        }
        for node in self.nodes.iter().filter(|node| node.custom_paint) {
            collector.add_layer("list", std::slice::from_ref(node), BoundsSpace::MenuLocal);
        }
        for (layer, controls) in [("toolbar", &layers.toolbar), ("controls", &layers.controls)] {
            collector.add_layer(layer, controls, BoundsSpace::MenuLocal);
        }
        for (layer, nodes) in [
            ("inventory_category", &layers.category_title),
            ("equipment_role", &layers.role_name),
            ("details", &layers.details),
            ("equipment_stats", &layers.equipment_stats),
            ("preview", &layers.preview),
        ] {
            collector.add_layer(layer, nodes, BoundsSpace::Screen);
        }
        if let Some((name, controls)) = &layers.modal {
            let layer = match *name {
                "Item action popup" => "popup",
                "Target selector" => "targets",
                "Discard confirmation" => "confirmation",
                _ => "feedback",
            };
            collector.add_modal(layer, name, controls);
        }
        if let Some(name) = layers.input_blocker {
            collector.set_blocker(name);
        }
        collector.set_inventory_details(InventoryDetails {
            browsed_row: hovered,
            scroll_offset: self.offset.unwrap_or_default(),
            scroll_limit: self.limit,
            scrollbar_captured: self.dragging,
            painted_modal: layers.modal.as_ref().map(|(name, _)| *name),
            equipment_focus: layers.equipment_focus,
            details_item: layers.details_item,
            preview_item: layers.preview_item,
            hover_bounds: collector.local_bounds(ui_rect(self.hover)),
            activation_bounds: collector.local_bounds(ui_rect(self.activation)),
            paint_clip: collector.local_bounds(ui_rect(self.paint_clip)),
            events: self.events.iter().cloned().collect(),
        });
    }

    pub(super) fn record<'a>(
        &mut self,
        nodes: Vec<UiNodeInspection>,
        frame: &InventoryListFrame,
        offset: f32,
        dragging: bool,
        events: impl Iterator<Item = &'a UiEvent>,
    ) {
        self.nodes = nodes;
        self.rows.clear();
        self.rows
            .extend(frame.rows.iter().map(|row| (row.index, row.hover)));
        self.bounds = frame.layout.bounds;
        self.hover = frame.layout.hover;
        self.activation = frame.layout.activation;
        self.paint_clip = frame.layout.paint_clip;
        self.thumb = frame.scrollbar.thumb;
        if let Some(previous) = self.offset
            && previous != offset
        {
            self.push_event(format!("scroll {previous:.2} -> {offset:.2}"));
        }
        self.offset = Some(offset);
        self.limit = frame.scrollbar.limit;
        self.dragging = dragging;
        for event in events {
            let id = match event {
                UiEvent::Clicked { id, .. } => *id,
                _ => continue,
            };
            let key = self
                .nodes
                .iter()
                .find(|node| node.id == id)
                .and_then(|node| node.binding_key);
            self.push_event(format!("row click node={id} key={key:?}"));
        }
    }

    pub(super) fn push_event(&mut self, event: String) {
        if self.events.len() == EVENT_LIMIT {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub(super) fn record_modal(&mut self, modal: Option<&'static str>) {
        if self.last_modal != modal {
            match modal {
                Some(active) => self.push_event(format!("modal: {active}")),
                None => self.push_event("modal closed".into()),
            }
            self.last_modal = modal;
        }
    }

    pub(super) fn paint(
        &self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        hovered: i32,
        layers: &InventoryLayers,
    ) {
        let green = [0.3, 1., 0.5, 1.];
        let amber = [1., 0.7, 0.2, 1.];
        let cyan = [0.2, 0.9, 1., 1.];
        let violet = [0.8, 0.5, 1., 1.];
        let outline = |r: Rect, color| {
            if r.w > 0. && r.h > 0. {
                surface.draw_outline(
                    UiRect::new(r.x, r.y, r.w, r.h).scaled(origin, scale),
                    1.,
                    color,
                );
            }
        };
        outline(self.hover, cyan);
        outline(self.activation, amber);
        outline(self.paint_clip, violet);
        outline(self.thumb, if self.dragging { amber } else { green });
        if let Some((_, bounds)) = self.rows.iter().find(|(index, _)| *index == hovered) {
            outline(*bounds, green);
        }
        for node in self.nodes.iter().filter(|node| node.captured) {
            surface.draw_outline(node.bounds.scaled(origin, scale), 2., amber);
        }
        for node in layers
            .toolbar
            .iter()
            .chain(&layers.controls)
            .filter(|node| node.visible && node.bounds.width > 0. && node.bounds.height > 0.)
        {
            let color = if node.captured {
                amber
            } else if node.hovered {
                cyan
            } else if node.enabled {
                [0.8, 0.8, 0.8, 0.55]
            } else {
                [0.6, 0.6, 0.6, 0.4]
            };
            surface.draw_outline(
                node.bounds.scaled(origin, scale),
                if node.captured { 2. } else { 1. },
                color,
            );
        }
        if let Some((_, nodes)) = &layers.modal {
            for node in nodes.iter().filter(|node| {
                node.interactive
                    && node.visible
                    && node.bounds.width > 0.
                    && node.bounds.height > 0.
            }) {
                let color = if node.captured {
                    amber
                } else if node.focused {
                    green
                } else {
                    cyan
                };
                surface.draw_outline(node.bounds, if node.captured { 2. } else { 1. }, color);
            }
        }

        let mut y = 20.;
        let mut line = |text: &str, color| {
            let [x, y_px] = [origin[0] + 8. * scale, origin[1] + y * scale];
            surface.draw_text(x + 1., y_px + 1., 12. * scale, 0., [0., 0., 0., 1.], text);
            surface.draw_text(x, y_px, 12. * scale, 0., color, text);
            y += 14.;
        };
        line(
            &format!(
                "InventoryList [{:.1}, {:.1}, {:.1}, {:.1}]",
                self.bounds.x, self.bounds.y, self.bounds.w, self.bounds.h,
            ),
            green,
        );
        line(
            "Hover (cyan) / activation (amber) / paint clip (violet)",
            cyan,
        );
        line(
            &format!(
                "Scroll {:.2}/{:.2}{}  browse row={hovered}",
                self.offset.unwrap_or(0.),
                self.limit,
                if self.dragging { " [captured]" } else { "" }
            ),
            green,
        );
        line(
            "Nodes: order / row / key / visible enabled hover capture focus",
            green,
        );
        for node in &self.nodes {
            line(
                &format!(
                    "{} {} {:?} {:?} {:?} {}{}{}{}{}",
                    node.name,
                    node.id,
                    node.paint_order,
                    self.row_for(node).map(|(index, _)| index),
                    node.binding_key,
                    if node.visible { "V" } else { "-" },
                    if node.enabled { "E" } else { "-" },
                    if node.hovered { "H" } else { "-" },
                    if node.captured { "C" } else { "-" },
                    if node.focused { "F" } else { "-" },
                ),
                if node.captured { amber } else { green },
            );
        }
        for event in &self.events {
            line(event, cyan);
        }
        if let Some((name, nodes)) = &layers.modal {
            line(&format!("Painted modal: {name}"), amber);
            for node in nodes.iter().filter(|node| node.interactive) {
                line(
                    &format!("{} {} order={:?}", node.name, flags(node), node.paint_order),
                    if node.captured { amber } else { green },
                );
            }
        }

        let mut y = 20.;
        let mut layer_line = |text: &str, color| {
            let x = origin[0] + 405. * scale;
            let y_px = origin[1] + y * scale;
            surface.draw_text(x + 1., y_px + 1., 12. * scale, 0., [0., 0., 0., 1.], text);
            surface.draw_text(x, y_px, 12. * scale, 0., color, text);
            y += 14.;
        };
        if let Some(blocker) = layers.input_blocker {
            layer_line(&format!("Active modal: {blocker}"), amber);
        }
        if let Some(focus) = layers.equipment_focus {
            layer_line(&format!("Equipment keyboard focus: {focus}"), green);
        }
        for (name, item) in [
            ("Details", layers.details_item),
            ("Preview", layers.preview_item),
        ] {
            if let Some(item) = item {
                layer_line(&format!("{name}: item={item} (custom paint)"), green);
            }
        }
        for (name, nodes) in [
            ("Toolbar", &layers.toolbar),
            ("Inventory controls", &layers.controls),
        ] {
            layer_line(name, green);
            if nodes.is_empty() {
                layer_line("No input frame", green);
            }
            for node in nodes {
                layer_line(
                    &format!(
                        "{} {} key={:?}{}",
                        node.name,
                        flags(node),
                        node.binding_key,
                        if node.selected { " selected" } else { "" },
                    ),
                    if node.captured { amber } else { green },
                );
            }
        }
    }
}

fn flags(node: &UiNodeInspection) -> String {
    [
        if node.visible { 'V' } else { '-' },
        if node.enabled { 'E' } else { '-' },
        if node.hovered { 'H' } else { '-' },
        if node.captured { 'C' } else { '-' },
        if node.focused { 'F' } else { '-' },
    ]
    .into_iter()
    .collect()
}
