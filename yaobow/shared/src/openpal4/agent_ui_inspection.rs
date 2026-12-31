use agent_server::{AgentCommand, AgentError, AgentResponse, protocol::UiHighlightParams};
use radiance::ui::{UiNodeInspection, UiRect, UiSurface};
use serde::Serialize;

use super::{menu_preview::PreparedPreview, native_ui::MenuFrameContext};

pub(super) const COMBAT_TAB: i32 = -2;

pub(super) fn supports_inspection(tab: i32) -> bool {
    matches!(tab, 0..=6)
}

#[derive(Serialize)]
struct Snapshot {
    tab: i32,
    portable_save: bool,
    field_save: bool,
    active_modal: Option<&'static str>,
    framebuffer_scale: Option<[f32; 2]>,
    nodes: Vec<Node>,
    #[serde(flatten)]
    inventory: Option<InventoryDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<SystemDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trade: Option<TradeDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hud: Option<HudDetails>,
}

#[derive(Clone, Copy)]
pub(super) enum BoundsSpace {
    Local([f32; 2], f32),
    Screen,
}

impl BoundsSpace {
    fn project(self, bounds: UiRect) -> UiRect {
        match self {
            Self::Local(origin, scale) => bounds.scaled(origin, scale),
            Self::Screen => bounds,
        }
    }

    pub(super) fn bounds(self, bounds: UiRect) -> [f32; 4] {
        rect_array(self.project(bounds))
    }
}

pub(super) struct InspectionCollector<'a> {
    frame: MenuFrameContext<'a>,
    tab: i32,
    portable_save: bool,
    field_save: bool,
    active_modal: Option<&'static str>,
    nodes: Vec<Node>,
    inventory: Option<InventoryDetails>,
    system: Option<SystemDetails>,
    trade: Option<TradeDetails>,
    hud: Option<HudDetails>,
    has_screen: bool,
}

impl<'a> InspectionCollector<'a> {
    pub(super) fn new(
        frame: MenuFrameContext<'a>,
        tab: i32,
        portable_save: bool,
        field_save: bool,
    ) -> Self {
        Self {
            frame,
            tab,
            portable_save,
            field_save,
            active_modal: None,
            nodes: Vec::new(),
            inventory: None,
            system: None,
            trade: None,
            hud: None,
            has_screen: false,
        }
    }

    pub(super) fn add_layer(
        &mut self,
        layer: &'static str,
        nodes: &[UiNodeInspection],
        space: BoundsSpace,
    ) {
        for node in nodes {
            self.nodes
                .push(Node::new(layer, node, space.project(node.bounds)));
        }
    }

    pub(super) fn add_screen_layer(
        &mut self,
        layer: &'static str,
        nodes: &[UiNodeInspection],
        space: BoundsSpace,
    ) {
        self.has_screen |= !nodes.is_empty();
        self.add_layer(layer, nodes, space);
    }

    pub(super) fn add_indexed_screen_layer(
        &mut self,
        layer: &'static str,
        nodes: impl IntoIterator<Item = (UiNodeInspection, Option<i32>)>,
    ) {
        for (node, row_index) in nodes {
            let mut out = Node::new(layer, &node, node.bounds);
            out.row_index = row_index;
            self.nodes.push(out);
            self.has_screen = true;
        }
    }

    pub(super) fn add_modal(
        &mut self,
        layer: &'static str,
        name: &'static str,
        nodes: &[UiNodeInspection],
    ) {
        self.set_blocker(name);
        self.add_layer(layer, nodes, BoundsSpace::Screen);
    }

    pub(super) fn paint_preview(&mut self, preview: &PreparedPreview) {
        let mut nodes = Vec::new();
        preview.paint(self.frame.ui, Some(&mut nodes));
        self.add_screen_layer("preview", &nodes, BoundsSpace::Screen);
    }

    pub(super) fn set_blocker(&mut self, name: &'static str) {
        self.active_modal = Some(name);
    }

    pub(super) fn mark_screen(&mut self) {
        self.has_screen = true;
    }

    pub(super) fn add_inventory_row(
        &mut self,
        node: &UiNodeInspection,
        row: Option<(i32, UiRect)>,
        space: BoundsSpace,
    ) {
        let mut out = Node::new("rows", node, space.project(node.bounds));
        if let Some((index, hover)) = row {
            out.row_index = Some(index);
            out.hover_bounds = Some(space.bounds(hover));
        }
        self.nodes.push(out);
    }

    pub(super) fn set_inventory_details(&mut self, details: InventoryDetails) {
        self.inventory = Some(details);
    }

    pub(super) fn set_system_details(&mut self, details: SystemDetails) {
        if let Some(name) = details.modal {
            self.set_blocker(name);
        }
        self.system = Some(details);
    }

    pub(super) fn set_trade_details(&mut self, details: TradeDetails) {
        self.trade = Some(details);
    }

    pub(super) fn set_hud_details(&mut self, details: HudDetails) {
        self.hud = Some(details);
    }

    pub(super) fn publish(self, agent: &mut AgentUiInspection) {
        if !self.has_screen && self.inventory.is_none() {
            agent.clear_frame();
            return;
        }
        agent.publish(
            Snapshot {
                tab: self.tab,
                portable_save: self.portable_save,
                field_save: self.field_save,
                active_modal: self.active_modal,
                framebuffer_scale: radiance_scripting::services::ui_host::ui_framebuffer_scale(),
                nodes: self.nodes,
                inventory: self.inventory,
                system: self.system,
                trade: self.trade,
                hud: self.hud,
            },
            self.frame.ui,
        );
    }
}

#[derive(Serialize)]
pub(super) struct HudDetails {
    pub portrait: Option<HudPortraitDetails>,
    pub minimap: Option<HudMinimapDetails>,
    pub hint: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
pub(super) struct HudPortraitDetails {
    pub leader: i32,
    pub hp_step: i32,
    pub rage_step: i32,
    pub locomotion: i32,
    pub timer: Option<i32>,
}

#[derive(Serialize)]
pub(super) struct HudMinimapDetails {
    pub surface_visible: bool,
    pub projection_bounds: Option<[f32; 4]>,
    pub caption: Option<String>,
    pub authored_icons: usize,
    pub reveal_icons: usize,
}

#[derive(Serialize)]
pub(super) struct TradeDetails {
    pub mode: &'static str,
    pub category: Option<i32>,
    pub rows: Vec<TradeRow>,
    pub cards: Vec<TradeCard>,
    pub preview_item: Option<i32>,
}

#[derive(Serialize)]
pub(super) struct TradeRow {
    pub index: usize,
    pub item: i32,
    pub equipment_handle: Option<String>,
    pub selected: bool,
    pub bounds: [f32; 4],
    pub quantity: Option<i32>,
}

#[derive(Serialize)]
pub(super) struct TradeCard {
    pub role: usize,
    pub slot: usize,
    pub eligible: Option<bool>,
    pub deltas: [i32; 5],
}

#[derive(Serialize)]
pub(super) struct SystemDetails {
    pub mode: &'static str,
    pub operation: &'static str,
    pub action: Option<&'static str>,
    pub target_slot: Option<i32>,
    pub page: Option<i32>,
    pub first_row: Option<i32>,
    pub selected_slot: Option<i32>,
    pub audio: Option<[Option<f32>; 2]>,
    pub feedback: Option<String>,
    #[serde(skip)]
    pub modal: Option<&'static str>,
}

#[derive(Serialize)]
pub(super) struct InventoryDetails {
    pub browsed_row: i32,
    pub scroll_offset: f32,
    pub scroll_limit: f32,
    pub scrollbar_captured: bool,
    pub painted_modal: Option<&'static str>,
    pub equipment_focus: Option<i32>,
    pub details_item: Option<i32>,
    pub preview_item: Option<i32>,
    pub hover_bounds: [f32; 4],
    pub activation_bounds: [f32; 4],
    pub paint_clip: [f32; 4],
    pub events: Vec<String>,
}

#[derive(Serialize)]
struct Node {
    layer: &'static str,
    id: u32,
    name: String,
    parent: Option<u32>,
    tree_index: usize,
    bounds: [f32; 4],
    binding_key: Option<u64>,
    #[serde(serialize_with = "Node::serialize_binding_key_text")]
    binding_key_text: Option<u64>,
    visible: bool,
    enabled: bool,
    hovered: bool,
    captured: bool,
    focused: bool,
    selected: bool,
    interactive: bool,
    custom_paint: bool,
    paint_order: Option<usize>,
    row_index: Option<i32>,
    hover_bounds: Option<[f32; 4]>,
}

impl Node {
    fn new(layer: &'static str, node: &UiNodeInspection, bounds: UiRect) -> Self {
        Self {
            layer,
            id: node.id,
            name: node.name.clone(),
            parent: node.parent,
            tree_index: node.tree_index,
            bounds: rect_array(bounds),
            binding_key: node.binding_key,
            binding_key_text: node.binding_key,
            visible: node.visible,
            enabled: node.enabled,
            hovered: node.hovered,
            captured: node.captured,
            focused: node.focused,
            selected: node.selected,
            interactive: node.interactive,
            custom_paint: node.custom_paint,
            paint_order: node.paint_order,
            row_index: None,
            hover_bounds: None,
        }
    }

    fn serialize_binding_key_text<S: serde::Serializer>(
        key: &Option<u64>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match key {
            Some(key) => serializer.collect_str(key),
            None => serializer.serialize_none(),
        }
    }

    fn highlightable(&self) -> bool {
        self.visible && self.bounds[2] > 0. && self.bounds[3] > 0.
    }
}

fn rect_array(rect: UiRect) -> [f32; 4] {
    [rect.x, rect.y, rect.width, rect.height]
}

#[derive(Default)]
pub(in crate::openpal4) struct AgentUiInspection {
    latest: Option<Snapshot>,
    highlight: Option<Highlight>,
}

struct Highlight {
    layer: &'static str,
    id: u32,
    tree_index: usize,
    binding_key: Option<u64>,
    row_index: Option<i32>,
    tab: i32,
    portable: bool,
    field_save: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::{menu_preview::PreviewGesture, native_ui::Rect};
    use radiance::ui::UiPointer;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn forging_collects_only_drawn_previews_in_screen_space() {
        let (recording, ui) = RecordingUiHost::create();
        let frame = MenuFrameContext {
            ui: &ui,
            origin: [100., 50.],
            scale: 1.5,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        let mut gesture = PreviewGesture::default();
        let mut agent = AgentUiInspection::default();
        for texture in [0, 12345] {
            let (resolved, _) = gesture
                .prepare(
                    frame,
                    3505,
                    Rect {
                        x: 8.,
                        y: 12.,
                        w: 40.,
                        h: 60.,
                    },
                )
                .unwrap();
            let preview = gesture.prepare_artwork(resolved, texture);
            let mut collector = InspectionCollector::new(frame, 4, false, false);
            collector.mark_screen();
            recording.calls.borrow_mut().clear();
            collector.paint_preview(&preview);
            collector.publish(&mut agent);
            let AgentResponse::UiInspection(snapshot) =
                agent.dispatch(AgentCommand::InspectUi, 4, false, false)
            else {
                panic!("expected Forging inspection");
            };
            let nodes = snapshot["nodes"].as_array().unwrap();
            assert_eq!(nodes.len(), usize::from(texture != 0));
            let drawn = recording.calls.borrow().iter().any(|call| {
                matches!(call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == texture)
            });
            assert_eq!(drawn, texture != 0);
            if let Some(node) = nodes.first() {
                assert_eq!(node["layer"], "preview");
                assert_eq!(node["name"], "Preview");
                assert_eq!(node["bounds"], serde_json::json!([112., 68., 60., 90.]));
            }
        }
    }

    #[test]
    fn collector_projects_local_layers_once_and_requires_a_screen() {
        let (_, ui) = RecordingUiHost::create();
        let frame = MenuFrameContext {
            ui: &ui,
            origin: [100., 50.],
            scale: 2.,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        let node = UiNodeInspection {
            id: 1,
            parent: None,
            tree_index: 0,
            name: "Button".into(),
            bounds: UiRect::new(4., 8., 10., 12.),
            binding_key: Some((1 << 63) + 1),
            visible: true,
            enabled: true,
            hovered: false,
            captured: false,
            focused: false,
            interactive: true,
            custom_paint: true,
            selected: false,
            paint_order: Some(0),
        };
        let mut agent = AgentUiInspection::default();
        let nodes = std::slice::from_ref(&node);
        let mut collector = InspectionCollector::new(frame, 4, false, false);
        collector.add_layer(
            "toolbar",
            nodes,
            BoundsSpace::Local(frame.origin, frame.scale),
        );
        let adjacent = UiNodeInspection {
            binding_key: Some((1 << 63) + 2),
            ..node.clone()
        };
        let unbound = UiNodeInspection {
            binding_key: None,
            ..node.clone()
        };
        collector.add_screen_layer(
            "forging",
            std::slice::from_ref(&adjacent),
            BoundsSpace::Screen,
        );
        collector.add_modal("forging_dialog", "Forging confirmation", &[unbound]);
        collector.set_blocker("Help");
        collector.publish(&mut agent);

        let AgentResponse::UiInspection(snapshot) =
            agent.dispatch(AgentCommand::InspectUi, 4, false, false)
        else {
            panic!("expected the collected screen");
        };
        assert_eq!(snapshot["active_modal"], "Help");
        assert_eq!(
            snapshot["nodes"][0]["bounds"],
            serde_json::json!([108., 66., 20., 24.])
        );
        assert_eq!(
            snapshot["nodes"][1]["bounds"],
            serde_json::json!([4., 8., 10., 12.])
        );
        assert_eq!(snapshot["nodes"][2]["layer"], "forging_dialog");
        assert_eq!(
            snapshot["nodes"][0]["binding_key_text"],
            "9223372036854775809"
        );
        assert_eq!(
            snapshot["nodes"][1]["binding_key_text"],
            "9223372036854775810"
        );
        assert_eq!(
            snapshot["nodes"][0]["binding_key"].as_u64(),
            node.binding_key
        );
        assert_eq!(
            snapshot["nodes"][2].get("binding_key_text"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(
            snapshot["nodes"][2]["bounds"],
            snapshot["nodes"][1]["bounds"]
        );
        assert!(snapshot.get("scroll_offset").is_none());

        let selection = |tree_index| {
            AgentCommand::HighlightUi(UiHighlightParams::Set {
                layer: "forging".into(),
                id: node.id,
                tree_index,
            })
        };
        assert!(matches!(
            agent.dispatch(selection(None), 4, false, false),
            AgentResponse::Ok
        ));
        assert!(matches!(
            agent.dispatch(selection(Some(9)), 4, false, false),
            AgentResponse::Error(_)
        ));

        let mut duplicate = Node::new("forging", &adjacent, adjacent.bounds);
        duplicate.tree_index = 1;
        agent.latest.as_mut().unwrap().nodes.push(duplicate);
        assert!(matches!(
            agent.dispatch(selection(None), 4, false, false),
            AgentResponse::Error(_)
        ));
        assert!(matches!(
            agent.dispatch(selection(Some(1)), 4, false, false),
            AgentResponse::Ok
        ));
        assert_eq!(agent.highlight.as_ref().unwrap().tree_index, 1);
        let mut next = agent.latest.take().unwrap();
        next.nodes.pop();
        agent.publish(next, frame.ui);
        assert!(agent.highlight.is_none(), "must not fall back to tree 0");

        let mut collector = InspectionCollector::new(frame, 4, false, false);
        collector.add_layer(
            "toolbar",
            nodes,
            BoundsSpace::Local(frame.origin, frame.scale),
        );
        collector.publish(&mut agent);
        assert!(matches!(
            agent.dispatch(AgentCommand::InspectUi, 4, false, false),
            AgentResponse::Error(_)
        ));
    }
}

impl AgentUiInspection {
    pub(in crate::openpal4) fn clear_frame(&mut self) {
        self.latest = None;
        self.highlight = None;
    }

    fn publish(&mut self, snapshot: Snapshot, surface: &dyn UiSurface) {
        if let Some(h) = &self.highlight {
            if let Some(node) = snapshot.nodes.iter().find(|node| {
                snapshot.tab == h.tab
                    && snapshot.portable_save == h.portable
                    && snapshot.field_save == h.field_save
                    && node.layer == h.layer
                    && node.id == h.id
                    && node.tree_index == h.tree_index
                    && node.binding_key == h.binding_key
                    && node.row_index == h.row_index
                    && node.highlightable()
            }) {
                let [x, y, w, h] = node.bounds;
                surface.draw_outline(UiRect::new(x, y, w, h), 3., [1., 0.2, 0.8, 1.]);
            } else {
                self.highlight = None;
            }
        }
        self.latest = Some(snapshot);
    }

    pub(in crate::openpal4) fn dispatch(
        &mut self,
        command: AgentCommand,
        tab: i32,
        portable: bool,
        field_save: bool,
    ) -> AgentResponse {
        self.dispatch_for(command, tab, portable, field_save, false)
    }

    pub(super) fn dispatch_trade(&mut self, command: AgentCommand) -> AgentResponse {
        self.dispatch_for(command, -1, false, false, true)
    }

    fn dispatch_for(
        &mut self,
        command: AgentCommand,
        tab: i32,
        portable: bool,
        field_save: bool,
        trade: bool,
    ) -> AgentResponse {
        if matches!(command, AgentCommand::HighlightUi(UiHighlightParams::Clear)) {
            self.highlight = None;
            return AgentResponse::Ok;
        }
        let Some(snapshot) = self.latest.as_ref().filter(|frame| {
            (trade
                || supports_inspection(tab)
                || tab == COMBAT_TAB
                || tab < 0 && frame.hud.is_some())
                && frame.tab == tab
                && frame.portable_save == portable
                && frame.field_save == field_save
                && frame.trade.is_some() == trade
        }) else {
            return AgentResponse::err(AgentError::conflict(
                "wait for a rendered PAL4 field HUD, combat HUD, menu, shop, or standalone save frame",
            ));
        };
        match command {
            AgentCommand::InspectUi => match serde_json::to_value(snapshot) {
                Ok(value) => AgentResponse::UiInspection(value),
                Err(error) => AgentResponse::err(AgentError::internal(error.to_string())),
            },
            AgentCommand::HighlightUi(UiHighlightParams::Set {
                layer,
                id,
                tree_index,
            }) => {
                let mut matches = snapshot.nodes.iter().filter(|node| {
                    node.layer == layer
                        && node.id == id
                        && tree_index.is_none_or(|index| node.tree_index == index)
                        && node.highlightable()
                });
                let node = matches.next();
                if matches.next().is_some() {
                    return AgentResponse::err(AgentError::bad_request(
                        "layer/id is ambiguous; specify tree_index from the latest UI frame",
                    ));
                }
                let Some(node) = node else {
                    return AgentResponse::err(AgentError::bad_request(
                        "node identity is not a visible control in the latest UI frame",
                    ));
                };
                self.highlight = Some(Highlight {
                    layer: node.layer,
                    id,
                    tree_index: node.tree_index,
                    binding_key: node.binding_key,
                    row_index: node.row_index,
                    tab,
                    portable,
                    field_save,
                });
                AgentResponse::Ok
            }
            _ => AgentResponse::err(AgentError::not_implemented(
                "not a PAL4 UI inspection command",
            )),
        }
    }
}
