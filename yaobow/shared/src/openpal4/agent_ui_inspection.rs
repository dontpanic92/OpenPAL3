use agent_server::{AgentCommand, AgentError, AgentResponse, protocol::UiHighlightParams};
use radiance::ui::{UiNodeInspection, UiRect, UiSurface};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Snapshot {
    tab: i32,
    portable_save: bool,
    active_modal: Option<&'static str>,
    framebuffer_scale: Option<[f32; 2]>,
    nodes: Vec<Node>,
    #[serde(flatten)]
    inventory: Option<InventoryDetails>,
}

impl Snapshot {
    pub(super) fn new(
        tab: i32,
        portable_save: bool,
        active_modal: Option<&'static str>,
        nodes: Vec<Node>,
        inventory: Option<InventoryDetails>,
    ) -> Self {
        Self {
            tab,
            portable_save,
            active_modal,
            framebuffer_scale: radiance_scripting::services::ui_host::ui_framebuffer_scale(),
            nodes,
            inventory,
        }
    }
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
pub(super) struct Node {
    layer: &'static str,
    id: u32,
    name: String,
    parent: Option<u32>,
    bounds: [f32; 4],
    binding_key: Option<u64>,
    visible: bool,
    enabled: bool,
    hovered: bool,
    captured: bool,
    focused: bool,
    selected: bool,
    interactive: bool,
    paint_order: Option<usize>,
    pub row_index: Option<i32>,
    pub hover_bounds: Option<[f32; 4]>,
}

impl Node {
    pub(super) fn from_layer<'a>(
        layer: &'static str,
        controls: &'a [UiNodeInspection],
        origin: [f32; 2],
        scale: f32,
    ) -> impl Iterator<Item = Self> + 'a {
        controls
            .iter()
            .map(move |node| Self::new(layer, node, node.bounds.scaled(origin, scale)))
    }

    pub(super) fn new(layer: &'static str, node: &UiNodeInspection, bounds: UiRect) -> Self {
        Self {
            layer,
            id: node.id,
            name: node.name.clone(),
            parent: node.parent,
            bounds: rect_array(bounds),
            binding_key: node.binding_key,
            visible: node.visible,
            enabled: node.enabled,
            hovered: node.hovered,
            captured: node.captured,
            focused: node.focused,
            selected: node.selected,
            interactive: node.interactive,
            paint_order: node.paint_order,
            row_index: None,
            hover_bounds: None,
        }
    }

    fn highlightable(&self) -> bool {
        self.visible && self.bounds[2] > 0. && self.bounds[3] > 0.
    }
}

pub(super) fn rect_array(rect: UiRect) -> [f32; 4] {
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
    binding_key: Option<u64>,
    row_index: Option<i32>,
    tab: i32,
    portable: bool,
}

impl AgentUiInspection {
    pub(in crate::openpal4) fn clear_frame(&mut self) {
        self.latest = None;
        self.highlight = None;
    }

    pub(super) fn publish(&mut self, snapshot: Snapshot, surface: &dyn UiSurface) {
        if let Some(h) = &self.highlight {
            if let Some(node) = snapshot.nodes.iter().find(|node| {
                snapshot.tab == h.tab
                    && snapshot.portable_save == h.portable
                    && node.layer == h.layer
                    && node.id == h.id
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
        if matches!(command, AgentCommand::HighlightUi(UiHighlightParams::Clear)) {
            self.highlight = None;
            return AgentResponse::Ok;
        }
        let Some(snapshot) = self.latest.as_ref().filter(|frame| {
            !field_save
                && (matches!(tab, 1..=4) || portable)
                && frame.tab == tab
                && frame.portable_save == portable
        }) else {
            return AgentResponse::err(AgentError::conflict(
                "open PAL4 Items, Equipment, Magic, or Forging and wait for a rendered UI frame",
            ));
        };
        match command {
            AgentCommand::InspectUi => match serde_json::to_value(snapshot) {
                Ok(value) => AgentResponse::UiInspection(value),
                Err(error) => AgentResponse::err(AgentError::internal(error.to_string())),
            },
            AgentCommand::HighlightUi(UiHighlightParams::Set { layer, id }) => {
                let Some(node) = snapshot
                    .nodes
                    .iter()
                    .find(|node| node.layer == layer && node.id == id && node.highlightable())
                else {
                    return AgentResponse::err(AgentError::bad_request(
                        "layer/id is not a visible control in the latest UI frame",
                    ));
                };
                self.highlight = Some(Highlight {
                    layer: node.layer,
                    id,
                    binding_key: node.binding_key,
                    row_index: node.row_index,
                    tab,
                    portable,
                });
                AgentResponse::Ok
            }
            _ => AgentResponse::err(AgentError::not_implemented(
                "not a PAL4 UI inspection command",
            )),
        }
    }
}
