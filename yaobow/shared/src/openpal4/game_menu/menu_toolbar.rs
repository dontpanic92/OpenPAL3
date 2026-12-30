use crosscom::ComRc;
use radiance::ui::{
    ControlKind, UiEvent, UiLayeredPointer, UiNode, UiNodeInspection, UiPointer, UiRect, UiTree,
    UiTreeFrame,
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use super::{MenuFrameContext, NativeLayout};
use crate::loaders::cegui::ui_tree::build_ui_tree;
#[cfg(feature = "agent")]
use crate::openpal4::agent_ui_inspection::{BoundsSpace, InspectionCollector};
use crate::openpal4::{
    comdef::IPal4MenuState,
    native_ui::{NativeAuthoredLabel, NativePainter, Rect, hit_button, paint_region},
};

pub(in crate::openpal4) const TAB_NAMES: [&str; 7] = [
    "Role",
    "Property",
    "Equipment",
    "Magic",
    "Forging",
    "Task",
    "System",
];
const HELP: u32 = TAB_NAMES.len() as u32;
const CLOSE: u32 = HELP + 1;
const LAYER_BASE: u32 = 0x10000;
const LABELS: u32 = LAYER_BASE + 7;
const LABEL_NAMES: [&str; 3] = ["staticMoney", "staticTimeInfo", "staticGameTimeInfo"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolbarAction {
    OpenTab(i32),
    Help,
    Close,
}

#[derive(Clone, Copy)]
pub(super) enum ToolbarLayer {
    Tabs = 4,
    Frame = 5,
    Info = 6,
}

#[derive(Clone, Copy)]
pub(super) enum ToolbarPart {
    Artwork(ToolbarLayer),
    Labels,
}

impl ToolbarPart {
    fn root_id(self) -> u32 {
        match self {
            Self::Artwork(layer) => LAYER_BASE + layer as u32,
            Self::Labels => LABELS,
        }
    }
}

pub(super) struct MenuToolbar {
    layouts: [NativeLayout; 3],
    tree: UiTree,
    labels: [NativeAuthoredLabel; 3],
    pointer: UiLayeredPointer,
}

pub(super) struct ToolbarFrame {
    resolved: UiTreeFrame,
    labels: [String; 3],
}

impl MenuToolbar {
    pub(super) fn new(
        tabs: Option<ComRc<IUiLayoutHandle>>,
        frame: Option<ComRc<IUiLayoutHandle>>,
        info: Option<ComRc<IUiLayoutHandle>>,
    ) -> Self {
        let layouts = [NativeLayout(tabs), NativeLayout(frame), NativeLayout(info)];
        let group = |layer: ToolbarLayer, name, controls: &[(u32, &str)]| {
            let layout = &layouts[layer as usize - ToolbarLayer::Tabs as usize];
            let root_id = LAYER_BASE + layer as u32;
            let mut root = UiNode::new(root_id, name, UiRect::default(), ControlKind::Panel);
            if let Some(layout) = &layout.0 {
                root.children = build_ui_tree(layout).roots().to_vec();
            }
            for node in &mut root.children {
                if let Some(&(id, _)) = controls.iter().find(|(_, name)| *name == node.name) {
                    node.id = id;
                    if !matches!(node.kind, ControlKind::Button { .. }) {
                        node.kind = hit_button(id, &node.name, Rect::default()).kind;
                    }
                } else {
                    node.id += (layer as u32) << 12;
                    if matches!(node.kind, ControlKind::Button { .. }) {
                        node.kind = ControlKind::Static;
                    }
                }
            }
            for &(id, name) in controls {
                if !root.children.iter().any(|node| node.id == id) {
                    root.children.push(hit_button(id, name, layout.rect(name)));
                }
            }
            root
        };
        let tabs = std::array::from_fn::<_, 7, _>(|i| (i as u32, TAB_NAMES[i]));
        let labels = LABEL_NAMES.map(|name| NativeAuthoredLabel::from_layout(&layouts[2], name));
        let mut label_root = UiNode::new(
            LABELS,
            "ToolbarLabels",
            UiRect::default(),
            ControlKind::Panel,
        );
        label_root.children = labels
            .iter()
            .zip(LABEL_NAMES)
            .enumerate()
            .map(|(i, (label, name))| paint_region(LABELS + 1 + i as u32, name, label.bounds))
            .collect();
        let mut tree = UiTree::from_roots(vec![
            group(ToolbarLayer::Info, "ToolbarInfo", &[(HELP, "btnHelp")]),
            group(ToolbarLayer::Frame, "ToolbarFrame", &[(CLOSE, "btnClose")]),
            group(ToolbarLayer::Tabs, "ToolbarTabs", &tabs),
            label_root,
        ]);
        tree.root_hit_first = true;
        Self {
            layouts,
            tree,
            labels,
            pointer: UiLayeredPointer::default(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.tree.reset_pointer();
        self.pointer = UiLayeredPointer::default();
    }

    pub(super) fn update(
        &mut self,
        context: MenuFrameContext<'_>,
        game: &ComRc<IPal4MenuState>,
        tab: i32,
        blocked: bool,
        portable: bool,
        order: impl IntoIterator<Item = ToolbarPart>,
    ) -> (UiPointer, Option<ToolbarAction>, ToolbarFrame) {
        let pointer = context.pointer;
        if blocked {
            self.reset();
        }
        let has_info = tab != 6 || portable;
        self.tree
            .set_visible(LAYER_BASE + ToolbarLayer::Info as u32, has_info);
        self.tree.set_visible(LABELS, has_info);
        for (index, part) in order.into_iter().enumerate() {
            let current = self
                .tree
                .roots()
                .iter()
                .position(|node| node.id == part.root_id())
                .expect("installed toolbar part");
            self.tree.roots_mut().swap(index, current);
        }
        let selected_tab = if portable { 1 } else { tab };
        for id in 0..=CLOSE {
            let node = self.tree.node_mut(id).expect("installed toolbar control");
            node.enabled = match node.id {
                HELP => tab != 6,
                CLOSE => true,
                id => game.tab_enabled(id as i32),
            };
            node.set_selected(node.id as i32 == selected_tab);
        }
        let (body_pointer, toolbar_pointer) = if blocked {
            (UiPointer::disabled(), UiPointer::disabled())
        } else if matches!(tab, 0..=6) {
            let over = self
                .tree
                .pointer_target([0.; 2], 1., pointer.x, pointer.y)
                .is_some();
            self.pointer.route(pointer, over)
        } else {
            (UiPointer::disabled(), pointer)
        };
        let (resolved, events) = self.tree.update_frame(
            context.ui,
            context.origin,
            [context.scale; 2],
            context.with_pointer(toolbar_pointer).screen_pointer(),
            None,
        );
        let action = if toolbar_pointer.released {
            events.into_iter().find_map(|event| match event {
                UiEvent::Clicked { id: HELP, .. } => Some(ToolbarAction::Help),
                UiEvent::Clicked { id: CLOSE, .. } => Some(ToolbarAction::Close),
                UiEvent::Clicked { id, .. } => Some(ToolbarAction::OpenTab(id as i32)),
                _ => None,
            })
        } else {
            None
        };
        let labels = if has_info {
            [
                game.money().to_string(),
                play_time(game.play_seconds(false)),
                play_time(game.play_seconds(true)),
            ]
        } else {
            Default::default()
        };
        (body_pointer, action, ToolbarFrame { resolved, labels })
    }

    pub(super) fn art(&self, layer: ToolbarLayer) -> &NativeLayout {
        &self.layouts[layer as usize - ToolbarLayer::Tabs as usize]
    }

    pub(super) fn inspect_local(
        &self,
        frame: &ToolbarFrame,
        context: MenuFrameContext<'_>,
    ) -> Vec<UiNodeInspection> {
        let mut nodes = self.tree.inspect_frame(&frame.resolved);
        for node in &mut nodes {
            let r = &mut node.bounds;
            r.x = (r.x - context.origin[0]) / context.scale;
            r.y = (r.y - context.origin[1]) / context.scale;
            r.width /= context.scale;
            r.height /= context.scale;
        }
        nodes
    }

    #[cfg(feature = "agent")]
    pub(super) fn collect_inspection(
        &self,
        frame: &ToolbarFrame,
        inspection: &mut InspectionCollector<'_>,
    ) {
        inspection.add_layer(
            "toolbar",
            &self.tree.inspect_frame(&frame.resolved),
            BoundsSpace::Screen,
        );
    }

    pub(super) fn paint(
        &self,
        frame: MenuFrameContext<'_>,
        part: ToolbarPart,
        toolbar: &ToolbarFrame,
    ) {
        if matches!(part, ToolbarPart::Labels) {
            self.paint_labels(frame, toolbar);
            return;
        }
        self.tree
            .paint_root_frame_with(part.root_id(), frame.ui, &toolbar.resolved, &|_, _| {});
    }

    fn paint_labels(&self, context: MenuFrameContext<'_>, toolbar: &ToolbarFrame) {
        self.tree
            .paint_root_frame_with(LABELS, context.ui, &toolbar.resolved, &|_, ctx| {
                let i = (ctx.id - LABELS - 1) as usize;
                let [w, h] = ctx.logical_size;
                self.labels[i].paint_in(
                    NativePainter::for_node(context.ui, ctx),
                    Rect {
                        w,
                        h,
                        ..Rect::default()
                    },
                    &toolbar.labels[i],
                );
            });
    }

    #[cfg(test)]
    pub(super) fn replace_help_bounds(
        &mut self,
        bounds: radiance::ui::UiRect,
    ) -> radiance::ui::UiRect {
        std::mem::replace(&mut self.tree.node_mut(HELP).unwrap().rect, bounds)
    }
}

fn play_time(seconds: i32) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
}
