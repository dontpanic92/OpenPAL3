use agent_server::{AgentCommand, AgentError, AgentResponse, protocol::UiHighlightParams};
use radiance::ui::{
    UiInspectionCollector, UiInspectionFrame, UiInspectionHighlight, UiInspectionSpace,
    UiInspectionTarget, UiLayerId, UiNodeInspection, UiRect, UiScreenId, UiSurface, UiTreeId,
    UiTreeInspection,
};
use serde::{Serialize, ser::SerializeSeq};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use super::native_ui::{MenuFrameContext, Rect};

pub(super) const COMBAT_TAB: i32 = -2;
const PRIMARY_TREE: UiTreeId = UiTreeId(0);

fn layer_id(name: &'static str) -> UiLayerId {
    static LAYERS: OnceLock<Mutex<HashMap<&'static str, UiLayerId>>> = OnceLock::new();
    let mut layers = LAYERS.get_or_init(Mutex::default).lock().unwrap();
    let next = UiLayerId(layers.len() as u64);
    *layers.entry(name).or_insert(next)
}

pub(super) fn local_inspector_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("YAOBOW_UI_INSPECTOR").is_some_and(|v| v == "1"))
}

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
    nodes: SnapshotNodes,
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
    fn inspection_space(self) -> UiInspectionSpace {
        match self {
            Self::Local(origin, scale) => UiInspectionSpace::Local {
                origin,
                scale: [scale; 2],
            },
            Self::Screen => UiInspectionSpace::Screen,
        }
    }

    pub(super) fn bounds(self, bounds: UiRect) -> [f32; 4] {
        rect_array(self.inspection_space().project(bounds))
    }
}

pub(super) struct InspectionCollector<'a> {
    frame: MenuFrameContext<'a>,
    tab: i32,
    portable_save: bool,
    field_save: bool,
    active_modal: Option<&'static str>,
    capture: UiInspectionCollector,
    entries: Vec<NodeEntry>,
    inventory_entries: Option<std::ops::Range<usize>>,
    wire_trees: Vec<WireTree>,
    framebuffer_scale: Option<[f32; 2]>,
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
        let framebuffer_scale = radiance_scripting::services::ui_host::ui_framebuffer_scale();
        let viewport = Rect::viewport(frame.ui);
        Self {
            frame,
            tab,
            portable_save,
            field_save,
            active_modal: None,
            capture: UiInspectionCollector::new(
                UiScreenId(0),
                0,
                UiRect::new(viewport.x, viewport.y, viewport.w, viewport.h),
                framebuffer_scale.unwrap_or([1.; 2]),
            ),
            entries: Vec::new(),
            inventory_entries: None,
            wire_trees: Vec::new(),
            framebuffer_scale,
            inventory: None,
            system: None,
            trade: None,
            hud: None,
            has_screen: false,
        }
    }

    fn layer(&mut self, name: &'static str, modal: bool) -> usize {
        self.capture.ensure_layer(layer_id(name), name, modal)
    }

    fn push(
        &mut self,
        layer: usize,
        owner: UiTreeId,
        node: UiNodeInspection,
        space: BoundsSpace,
        details: NodeDetails,
    ) {
        let (tree, node) =
            self.capture
                .layer_mut(layer)
                .push_node(owner, node, space.inspection_space());
        self.entries.push(NodeEntry {
            layer,
            tree,
            node,
            details,
        });
    }

    pub(super) fn add_layer(
        &mut self,
        layer: &'static str,
        nodes: &[UiNodeInspection],
        space: BoundsSpace,
    ) {
        if !nodes.is_empty() {
            debug_assert!(nodes.iter().all(|node| node.tree_index == 0));
            let layer = self.layer(layer, false);
            for node in nodes {
                self.push(
                    layer,
                    PRIMARY_TREE,
                    node.clone(),
                    space,
                    NodeDetails::default(),
                );
            }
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

    /// Submit the layer's primary screen-space tree without cloning its nodes.
    pub(super) fn add_owned_screen_layer(
        &mut self,
        name: &'static str,
        nodes: Vec<UiNodeInspection>,
    ) {
        if nodes.is_empty() {
            return;
        }
        self.has_screen = true;
        debug_assert!(nodes.iter().all(|node| node.tree_index == 0));
        let layer = self.layer(name, false);
        if self.capture.layer_mut(layer).trees.is_empty() {
            let count = nodes.len();
            let (tree, _) = self.capture.layer_mut(layer).push_tree(UiTreeInspection {
                id: PRIMARY_TREE,
                nodes,
            });
            self.entries.extend((0..count).map(|node| NodeEntry {
                layer,
                tree,
                node,
                details: NodeDetails::default(),
            }));
        } else {
            for node in nodes {
                self.push(
                    layer,
                    PRIMARY_TREE,
                    node,
                    BoundsSpace::Screen,
                    NodeDetails::default(),
                );
            }
        }
    }

    /// Append an explicitly identified tree, assigning wire indices in presentation order.
    /// Use this for every tree in the layer, with a distinct ID for each logical owner.
    pub(super) fn add_screen_tree(
        &mut self,
        layer: &'static str,
        tree: UiTreeInspection,
        mut annotate: impl FnMut(&mut UiNodeInspection) -> Option<i32>,
    ) {
        if tree.nodes.is_empty() {
            return;
        }
        let layer = self.layer(layer, false);
        let paint_offset = self
            .wire_trees
            .iter()
            .rev()
            .filter(|entry| entry.layer == layer)
            .find_map(|entry| entry.next_paint_order)
            .unwrap_or(0);
        let (tree_index, tree) = self.capture.layer_mut(layer).push_tree(tree);
        let next_paint_order = tree
            .nodes
            .iter()
            .rev()
            .find_map(|node| node.paint_order)
            .map(|order| order + paint_offset + 1);
        for (index, node) in tree.nodes.iter_mut().enumerate() {
            self.entries.push(NodeEntry {
                layer,
                tree: tree_index,
                node: index,
                details: NodeDetails {
                    row_index: annotate(node),
                    hover_bounds: None,
                },
            });
        }
        self.wire_trees.push(WireTree {
            layer,
            tree: tree_index,
            paint_offset,
            next_paint_order,
        });
        self.has_screen = true;
    }

    pub(super) fn add_modal(
        &mut self,
        layer: &'static str,
        name: &'static str,
        nodes: &[UiNodeInspection],
    ) {
        let layer = self.begin_modal(layer, name);
        if !nodes.is_empty() {
            debug_assert!(nodes.iter().all(|node| node.tree_index == 0));
            for node in nodes {
                self.push(
                    layer,
                    PRIMARY_TREE,
                    node.clone(),
                    BoundsSpace::Screen,
                    NodeDetails::default(),
                );
            }
        }
    }

    /// Register the owning layer even when it has no inspectable widgets.
    pub(super) fn begin_modal(&mut self, layer: &'static str, name: &'static str) -> usize {
        self.has_screen = true;
        self.active_modal = Some(name);
        self.layer(layer, true)
    }

    pub(super) fn mark_modal_layer(&mut self, layer: &'static str) {
        self.layer(layer, true);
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
        let layer = self.layer("rows", false);
        let details = row.map_or_else(NodeDetails::default, |(index, hover)| NodeDetails {
            row_index: Some(index),
            hover_bounds: Some(space.bounds(hover)),
        });
        self.push(layer, PRIMARY_TREE, node.clone(), space, details);
    }

    pub(super) fn set_inventory_details(&mut self, details: InventoryDetails) {
        self.inventory = Some(details);
    }

    pub(super) fn submit_inventory(&mut self, collect: impl FnOnce(&mut Self)) {
        debug_assert!(self.inventory_entries.is_none());
        let start = self.entries.len();
        collect(self);
        self.inventory_entries = Some(start..self.entries.len());
    }

    pub(super) fn set_system_details(&mut self, details: SystemDetails) {
        if let Some(name) = details.modal {
            self.active_modal = Some(name);
        }
        self.system = Some(details);
    }

    pub(super) fn set_trade_details(&mut self, details: TradeDetails) {
        self.trade = Some(details);
    }

    pub(super) fn set_hud_details(&mut self, details: HudDetails) {
        self.hud = Some(details);
    }

    pub(super) fn publish(mut self, agent: &mut AgentUiInspection) {
        if !self.has_screen && self.inventory.is_none() {
            agent.clear_frame();
            return;
        }
        agent.frame_id += 1;
        let screen = agent
            .latest
            .as_ref()
            .filter(|previous| {
                previous.tab == self.tab
                    && previous.portable_save == self.portable_save
                    && previous.field_save == self.field_save
                    && previous.trade.is_some() == self.trade.is_some()
            })
            .map_or(UiScreenId(agent.frame_id), |previous| {
                previous.nodes.frame.screen
            });
        let mut frame = self.capture.finish();
        frame.screen = screen;
        frame.frame_id = agent.frame_id;
        if let Some(inventory) = self.inventory_entries {
            // Legacy clients receive inventory nodes last; picking uses composition order.
            self.entries[inventory.start..].rotate_left(inventory.len());
        }
        let nodes = SnapshotNodes {
            frame,
            entries: self.entries,
            wire_trees: self.wire_trees,
        };
        agent.publish(
            Snapshot {
                tab: self.tab,
                portable_save: self.portable_save,
                field_save: self.field_save,
                active_modal: self.active_modal,
                framebuffer_scale: self.framebuffer_scale,
                nodes,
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

#[derive(Default)]
struct NodeDetails {
    row_index: Option<i32>,
    hover_bounds: Option<[f32; 4]>,
}

struct WireTree {
    layer: usize,
    tree: usize,
    paint_offset: usize,
    next_paint_order: Option<usize>,
}

struct SnapshotNodes {
    frame: UiInspectionFrame,
    // The wire format keeps append order, even when a layer is visited twice.
    entries: Vec<NodeEntry>,
    wire_trees: Vec<WireTree>,
}

impl SnapshotNodes {
    fn wire_tree_index(&self, entry: &NodeEntry, node: &UiNodeInspection) -> usize {
        self.wire_tree(entry)
            .map_or(node.tree_index, |tree| tree.tree)
    }

    fn wire_tree(&self, entry: &NodeEntry) -> Option<&WireTree> {
        self.wire_trees
            .iter()
            .find(|tree| tree.layer == entry.layer && tree.tree == entry.tree)
    }
}

struct NodeEntry {
    layer: usize,
    tree: usize,
    node: usize,
    details: NodeDetails,
}

impl NodeEntry {
    fn node<'a>(&self, frame: &'a UiInspectionFrame) -> &'a UiNodeInspection {
        &frame.layers[self.layer].trees[self.tree].nodes[self.node]
    }

    fn target(&self, frame: &UiInspectionFrame) -> UiInspectionTarget {
        let layer = &frame.layers[self.layer];
        let tree = &layer.trees[self.tree];
        let node = &tree.nodes[self.node];
        UiInspectionTarget {
            screen: frame.screen,
            layer: layer.id,
            tree: tree.id,
            node: node.id,
            binding: node.binding_key,
        }
    }
}

impl Serialize for SnapshotNodes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.entries.len()))?;
        for entry in &self.entries {
            let node = entry.node(&self.frame);
            let wire_tree = self.wire_tree(entry);
            seq.serialize_element(&Node::new(
                &self.frame.layers[entry.layer].name,
                node,
                &entry.details,
                wire_tree.map_or(node.tree_index, |tree| tree.tree),
                node.paint_order
                    .map(|order| order + wire_tree.map_or(0, |tree| tree.paint_offset)),
            ))?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct Node<'a> {
    layer: &'a str,
    id: u32,
    name: &'a str,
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

impl<'a> Node<'a> {
    fn new(
        layer: &'a str,
        node: &'a UiNodeInspection,
        details: &NodeDetails,
        tree_index: usize,
        paint_order: Option<usize>,
    ) -> Self {
        Self {
            layer,
            id: node.id,
            name: &node.name,
            parent: node.parent,
            tree_index,
            bounds: rect_array(node.bounds),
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
            paint_order,
            row_index: details.row_index,
            hover_bounds: details.hover_bounds,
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
}

fn rect_array(rect: UiRect) -> [f32; 4] {
    [rect.x, rect.y, rect.width, rect.height]
}

#[derive(Default)]
pub(in crate::openpal4) struct AgentUiInspection {
    latest: Option<Snapshot>,
    frame_id: u64,
    highlight: UiInspectionHighlight,
    highlight_row: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::menu_preview::PreviewGesture;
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
            preview.paint(&ui, None);
            let uninspected = std::mem::take(&mut *recording.calls.borrow_mut());
            let mut nodes = Vec::new();
            preview.paint(&ui, Some(&mut nodes));
            assert_eq!(*recording.calls.borrow(), uninspected);
            collector.add_screen_layer("preview", &nodes, BoundsSpace::Screen);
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
    fn an_empty_modal_still_publishes_its_boundary() {
        let (_, ui) = RecordingUiHost::create();
        let context = MenuFrameContext {
            ui: &ui,
            origin: [0.; 2],
            scale: 1.,
            pointer: UiPointer::disabled(),
            clock: 0.,
        };
        let mut agent = AgentUiInspection::default();
        let mut collector = InspectionCollector::new(context, 4, false, false);
        collector.begin_modal("help", "Help");
        collector.publish(&mut agent);
        let [layer] = agent.frame().unwrap().layers.as_slice() else {
            panic!("expected a standalone modal layer");
        };
        assert_eq!(layer.name, "help");
        assert!(layer.modal && layer.trees.is_empty());
    }

    #[test]
    fn collector_projects_local_layers_once_and_requires_a_screen() {
        let (recording, ui) = RecordingUiHost::create();
        recording.set_display_size(800, 600);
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
            hit_bounds: Some(UiRect::new(4., 8., 10., 12.)),
            custom_paint_clip: None,
            participation: radiance::ui::UiParticipation::PaintAndInput,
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
        collector.add_layer("toolbar", nodes, BoundsSpace::Screen);
        collector.add_modal("help", "Help", &[]);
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
        assert_eq!(snapshot["nodes"][3]["layer"], "toolbar");
        assert_eq!(snapshot["nodes"].as_array().unwrap().len(), 4);
        let generic = &agent.latest.as_ref().unwrap().nodes.frame;
        let modal = generic.layers.last().unwrap();
        assert_eq!(modal.name, "help");
        assert!(modal.modal && modal.trees.is_empty());
        let point = [110., 70.];
        let mut help_only = generic.clone();
        help_only
            .layers
            .retain(|layer| layer.name != "forging_dialog");
        assert_eq!(help_only.pick(point, UiInspectionSpace::Screen), None);
        help_only.layers.pop();
        assert_eq!(
            help_only
                .pick(point, UiInspectionSpace::Screen)
                .unwrap()
                .layer,
            layer_id("toolbar")
        );
        assert_eq!(generic.layers[0].trees[0].nodes.len(), 2);
        assert_eq!(
            generic.layers[0].trees[0].nodes[0].hit_bounds,
            Some(UiRect::new(108., 66., 20., 24.))
        );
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

        let first = UiTreeId(10);
        let second = UiTreeId(11);
        let tree = |id| UiTreeInspection {
            id,
            nodes: vec![adjacent.clone()],
        };
        let mut collector = InspectionCollector::new(frame, 4, false, false);
        collector.add_screen_tree("forging", tree(first), |_| None);
        collector.add_screen_tree("forging", tree(second), |_| Some(4));
        collector.publish(&mut agent);
        assert!(matches!(
            agent.dispatch(selection(None), 4, false, false),
            AgentResponse::Error(_)
        ));
        assert!(matches!(
            agent.dispatch(selection(Some(1)), 4, false, false),
            AgentResponse::Ok
        ));
        assert_eq!(agent.highlight.target().unwrap().tree, second);

        let mut collector = InspectionCollector::new(frame, 4, false, false);
        collector.add_screen_tree("forging", tree(second), |_| Some(4));
        collector.add_screen_tree("forging", tree(first), |_| None);
        collector.publish(&mut agent);
        assert_eq!(agent.highlight.target().unwrap().tree, second);
        let AgentResponse::UiInspection(reordered) =
            agent.dispatch(AgentCommand::InspectUi, 4, false, false)
        else {
            panic!("expected the reordered trees");
        };
        assert_eq!(reordered["nodes"][0]["row_index"], 4);
        assert_eq!(reordered["nodes"][0]["tree_index"], 0);
        assert_eq!(reordered["nodes"][1]["tree_index"], 1);
        assert_eq!(reordered["nodes"][0]["paint_order"], 0);
        assert_eq!(reordered["nodes"][1]["paint_order"], 1);
        let generic = &agent.latest.as_ref().unwrap().nodes.frame;
        assert_eq!(generic.layers[0].trees[0].id, second);
        assert_eq!(generic.layers[0].trees[1].id, first);
        assert_eq!(generic.layers[0].trees[1].nodes[0].tree_index, 0);
        assert_eq!(generic.layers[0].trees[1].nodes[0].paint_order, Some(0));

        let mut collector = InspectionCollector::new(frame, 4, false, false);
        collector.add_screen_tree("forging", tree(second), |_| Some(5));
        collector.publish(&mut agent);
        assert!(agent.highlight.target().is_none(), "row index changed");

        assert!(matches!(
            agent.dispatch(selection(Some(0)), 4, false, false),
            AgentResponse::Ok
        ));
        let mut collector = InspectionCollector::new(frame, 4, false, false);
        collector.add_screen_tree("forging", tree(first), |_| None);
        collector.publish(&mut agent);
        assert!(
            agent.highlight.target().is_none(),
            "must not fall back to the new tree at index 0"
        );

        assert!(matches!(
            agent.dispatch(selection(Some(0)), 4, false, false),
            AgentResponse::Ok
        ));
        let mut collector = InspectionCollector::new(frame, 4, true, false);
        collector.add_screen_tree("forging", tree(first), |_| None);
        collector.publish(&mut agent);
        assert!(agent.highlight.target().is_none(), "screen mode changed");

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

        let other_tree = UiNodeInspection {
            tree_index: 3,
            ..node.clone()
        };
        let mut collector = InspectionCollector::new(frame, 4, false, false);
        collector.add_owned_screen_layer("toolbar", vec![node.clone()]);
        let controls = collector.layer("controls", false);
        collector.push(
            controls,
            UiTreeId(7),
            other_tree.clone(),
            BoundsSpace::Screen,
            NodeDetails::default(),
        );
        collector.push(
            controls,
            PRIMARY_TREE,
            node.clone(),
            BoundsSpace::Screen,
            NodeDetails::default(),
        );
        let toolbar = collector.layer("toolbar", false);
        collector.push(
            toolbar,
            UiTreeId(8),
            other_tree,
            BoundsSpace::Screen,
            NodeDetails::default(),
        );
        collector.publish(&mut agent);
        let AgentResponse::UiInspection(snapshot) =
            agent.dispatch(AgentCommand::InspectUi, 4, false, false)
        else {
            panic!("expected the collected screen");
        };
        let order: Vec<_> = snapshot["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| {
                (
                    node["layer"].as_str().unwrap(),
                    node["tree_index"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            order,
            [
                ("toolbar", 0),
                ("controls", 3),
                ("controls", 0),
                ("toolbar", 3)
            ]
        );
    }
}

impl AgentUiInspection {
    #[cfg(test)]
    pub(super) fn frame(&self) -> Option<&UiInspectionFrame> {
        self.latest.as_ref().map(|snapshot| &snapshot.nodes.frame)
    }

    pub(super) fn draw_local_inspector(&self) {
        if !local_inspector_enabled() {
            return;
        }
        if let Some(snapshot) = self.latest.as_ref() {
            radiance_scripting::services::ui_host::with_ui_frame(|ui, _| {
                radiance::ui::UiInspector::draw_passive(ui, &snapshot.nodes.frame);
            });
        }
    }

    pub(in crate::openpal4) fn clear_frame(&mut self) {
        self.latest = None;
        self.clear_highlight();
    }

    fn clear_highlight(&mut self) {
        self.highlight.clear();
        self.highlight_row = None;
    }

    fn publish(&mut self, snapshot: Snapshot, surface: &dyn UiSurface) {
        if self.highlight.target().is_some() {
            let frame = &snapshot.nodes.frame;
            let node = self.highlight.update(frame).filter(|node| {
                snapshot.nodes.entries.iter().any(|entry| {
                    entry.details.row_index == self.highlight_row
                        && std::ptr::eq(entry.node(frame), *node)
                })
            });
            if let Some(node) = node {
                surface.draw_outline(node.bounds, 3., [1., 0.2, 0.8, 1.]);
            } else {
                self.clear_highlight();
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
            self.clear_highlight();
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
                let frame = &snapshot.nodes.frame;
                let mut matches = snapshot.nodes.entries.iter().filter(|entry| {
                    let node = entry.node(frame);
                    frame.layers[entry.layer].name == layer
                        && node.id == id
                        && tree_index.is_none_or(|index| {
                            snapshot.nodes.wire_tree_index(entry, node) == index
                        })
                        && UiInspectionHighlight::is_highlightable(node)
                });
                let entry = matches.next();
                if matches.next().is_some() {
                    return AgentResponse::err(AgentError::bad_request(
                        "layer/id is ambiguous; specify tree_index from the latest UI frame",
                    ));
                }
                let Some(entry) =
                    entry.filter(|entry| self.highlight.select(frame, entry.target(frame)))
                else {
                    return AgentResponse::err(AgentError::bad_request(
                        "node identity is not a visible control in the latest UI frame",
                    ));
                };
                self.highlight_row = entry.details.row_index;
                AgentResponse::Ok
            }
            _ => AgentResponse::err(AgentError::not_implemented(
                "not a PAL4 UI inspection command",
            )),
        }
    }
}
