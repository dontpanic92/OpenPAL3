//! Snapshots of composed retained screens, independent of rendering and transport.

use super::{UiNodeInspection, UiPainter, UiRect, UiScopedPainter, UiSurface, UiTree, UiTreeFrame};

/// Identity of a logical screen instance. Keep it across frame updates; assign
/// a new one when the screen owner is replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiScreenId(pub u64);

/// Identity of a layer within a screen, independent of its name and paint position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiLayerId(pub u64);

/// Identity of a logical tree within a layer. Assign a new one when replacing
/// the owner, not when rebuilding or cloning its current presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiTreeId(pub u64);

/// Identity of a widget or of the current semantic binding of a reused widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiInspectionTarget {
    pub screen: UiScreenId,
    pub layer: UiLayerId,
    pub tree: UiTreeId,
    pub node: u32,
    pub binding: Option<u64>,
}

/// Coordinate space of inspection bounds supplied by a presentation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiInspectionSpace {
    /// Already in logical screen pixels, as returned by prepared-tree inspection.
    Screen,
    /// Relative to a presentation origin in logical screen pixels.
    Local { origin: [f32; 2], scale: [f32; 2] },
}

impl UiInspectionSpace {
    pub fn project(self, bounds: UiRect) -> UiRect {
        match self {
            Self::Screen => bounds,
            Self::Local { origin, scale } => bounds.scaled_xy(origin, scale),
        }
    }
}

/// One inspected presentation. Viewport and node bounds are in logical screen
/// coordinates, before conversion to framebuffer pixels.
#[derive(Clone, Debug)]
pub struct UiInspectionFrame {
    pub screen: UiScreenId,
    pub frame_id: u64,
    pub viewport: UiRect,
    pub framebuffer_scale: [f32; 2],
    /// Layers in presentation order, with distinct IDs within the screen.
    pub layers: Vec<UiLayerInspection>,
}

impl UiInspectionFrame {
    /// Convert absolute logical screen bounds to framebuffer pixels. The
    /// viewport origin is already accounted for in the supplied bounds.
    pub fn framebuffer_bounds(&self, bounds: UiRect) -> UiRect {
        bounds.scaled_xy([0.; 2], self.framebuffer_scale)
    }

    /// Resolve an exact identity, without falling back to a node that now
    /// occupies the same position. Visibility is reported by the returned node.
    pub fn node(&self, target: UiInspectionTarget) -> Option<&UiNodeInspection> {
        if self.screen != target.screen {
            return None;
        }
        self.layers
            .iter()
            .find(|layer| layer.id == target.layer)?
            .trees
            .iter()
            .find(|tree| tree.id == target.tree)?
            .nodes
            .iter()
            .find(|node| node.id == target.node && node.binding_key == target.binding)
    }

    /// Pick the frontmost inspected widget at a point, in the supplied
    /// coordinate space. This is a geometry probe, not gameplay hit testing.
    /// Layers below the frontmost modal are excluded.
    pub fn pick(&self, [x, y]: [f32; 2], space: UiInspectionSpace) -> Option<UiInspectionTarget> {
        if !space.project(self.viewport).contains(x, y) {
            return None;
        }
        for layer in self.layers.iter().rev() {
            for tree in layer.trees.iter().rev() {
                for node in tree.nodes.iter().rev() {
                    let bounds = if node.paint_order.is_some() {
                        Some(node.bounds)
                    } else {
                        node.hit_bounds
                    };
                    if UiInspectionHighlight::is_highlightable(node)
                        && bounds.is_some_and(|bounds| space.project(bounds).contains(x, y))
                    {
                        return Some(UiInspectionTarget {
                            screen: self.screen,
                            layer: layer.id,
                            tree: tree.id,
                            node: node.id,
                            binding: node.binding_key,
                        });
                    }
                }
            }
            if layer.modal {
                break;
            }
        }
        None
    }
}

/// Tracks one highlighted widget by identity, never by its last position.
#[derive(Default)]
pub struct UiInspectionHighlight {
    target: Option<UiInspectionTarget>,
}

impl UiInspectionHighlight {
    /// Select a visible node with drawable bounds. A rejected request leaves
    /// the current selection unchanged.
    pub fn select(&mut self, frame: &UiInspectionFrame, target: UiInspectionTarget) -> bool {
        if Self::resolve(frame, target).is_none() {
            return false;
        }
        self.target = Some(target);
        true
    }

    pub fn target(&self) -> Option<UiInspectionTarget> {
        self.target
    }

    /// Disabled and input-only controls can still be highlighted.
    pub fn is_highlightable(node: &UiNodeInspection) -> bool {
        node.visible && node.bounds.width > 0. && node.bounds.height > 0.
    }

    /// Drop the selection explicitly, including when no screen is presented.
    pub fn clear(&mut self) {
        self.target = None;
    }

    /// Resolve against each new presentation before drawing the highlight.
    /// Missing or hidden targets are cleared and do not reappear on their own.
    pub fn update<'a>(&mut self, frame: &'a UiInspectionFrame) -> Option<&'a UiNodeInspection> {
        let node = Self::resolve(frame, self.target?);
        if node.is_none() {
            self.clear();
        }
        node
    }

    fn resolve(frame: &UiInspectionFrame, target: UiInspectionTarget) -> Option<&UiNodeInspection> {
        frame
            .node(target)
            .filter(|node| Self::is_highlightable(node))
    }
}

#[derive(Clone, Debug)]
pub struct UiLayerInspection {
    pub id: UiLayerId,
    pub name: String,
    pub modal: bool,
    /// Source trees in presentation order, with distinct IDs within the layer.
    pub trees: Vec<UiTreeInspection>,
}

#[derive(Clone, Debug)]
pub struct UiTreeInspection {
    pub id: UiTreeId,
    /// Retained traversal order. Node and parent IDs are local to this tree.
    /// Ordering across trees and layers comes from their enclosing vectors.
    pub nodes: Vec<UiNodeInspection>,
}

impl UiTreeInspection {
    /// Capture a prepared tree without advancing input or submitting paint.
    pub fn from_frame(id: UiTreeId, tree: &UiTree, frame: &UiTreeFrame) -> Self {
        Self {
            id,
            nodes: tree.inspect_frame(frame),
        }
    }

    /// Present a prepared tree and record the state used to paint it.
    pub fn present(
        id: UiTreeId,
        surface: &dyn UiSurface,
        tree: &UiTree,
        frame: &UiTreeFrame,
        painter: Option<&UiPainter<'_>>,
    ) -> Self {
        let mut nodes = Vec::new();
        tree.present_frame(surface, frame, painter, Some(&mut nodes));
        Self { id, nodes }
    }
}

/// How the presentation used the prepared tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiInspectionPass {
    Painted,
    InputOnly,
}

/// Collect inspection data in presentation order. Create only when
/// inspection is enabled; normal painting does not depend on this collector.
pub struct UiInspectionCollector {
    frame: UiInspectionFrame,
}

impl UiInspectionCollector {
    pub fn new(
        screen: UiScreenId,
        frame_id: u64,
        viewport: UiRect,
        framebuffer_scale: [f32; 2],
    ) -> Self {
        Self {
            frame: UiInspectionFrame {
                screen,
                frame_id,
                viewport,
                framebuffer_scale,
                layers: Vec::new(),
            },
        }
    }

    /// Append a layer and collect its trees in presentation order, using
    /// logical owner IDs rather than the position in which they were appended.
    pub fn layer(
        &mut self,
        id: UiLayerId,
        name: impl Into<String>,
        modal: bool,
        collect: impl FnOnce(&mut UiLayerInspection),
    ) -> usize {
        let mut layer = UiLayerInspection {
            id,
            name: name.into(),
            modal,
            trees: Vec::new(),
        };
        collect(&mut layer);
        let index = self.frame.layers.len();
        self.frame.layers.push(layer);
        index
    }

    /// Resume a layer whose presentation is submitted in more than one pass.
    pub fn ensure_layer(&mut self, id: UiLayerId, name: &str, modal: bool) -> usize {
        if let Some(index) = self.frame.layers.iter().position(|layer| layer.id == id) {
            self.frame.layers[index].modal |= modal;
            index
        } else {
            self.layer(id, name, modal, |_| {})
        }
    }

    pub fn layer_mut(&mut self, index: usize) -> &mut UiLayerInspection {
        &mut self.frame.layers[index]
    }

    pub fn finish(self) -> UiInspectionFrame {
        self.frame
    }
}

impl UiLayerInspection {
    /// Move an already captured tree into this layer without cloning its nodes.
    pub fn push_tree(&mut self, tree: UiTreeInspection) -> (usize, &mut UiTreeInspection) {
        let index = self.trees.len();
        self.trees.push(tree);
        (index, &mut self.trees[index])
    }

    /// Append a node to its logical tree, creating the tree on first submission.
    /// Returns its tree and node positions in the snapshot.
    pub fn push_node(
        &mut self,
        id: UiTreeId,
        mut node: UiNodeInspection,
        space: UiInspectionSpace,
    ) -> (usize, usize) {
        node.bounds = space.project(node.bounds);
        node.hit_bounds = node.hit_bounds.map(|bounds| space.project(bounds));
        node.custom_paint_clip = node.custom_paint_clip.map(|bounds| space.project(bounds));
        let tree = self
            .trees
            .iter()
            .position(|tree| tree.id == id)
            .unwrap_or_else(|| {
                let index = self.trees.len();
                self.trees.push(UiTreeInspection {
                    id,
                    nodes: Vec::new(),
                });
                index
            });
        let nodes = &mut self.trees[tree].nodes;
        let index = nodes.len();
        nodes.push(node);
        (tree, index)
    }

    /// Paint the tree on the supplied surface and record it in this layer.
    pub fn present_tree(
        &mut self,
        id: UiTreeId,
        surface: &dyn UiSurface,
        tree: &UiTree,
        frame: &UiTreeFrame,
        painter: Option<&UiPainter<'_>>,
    ) {
        self.push_tree(UiTreeInspection::present(id, surface, tree, frame, painter));
    }

    /// Paint and record a tree whose custom nodes draw through scoped painters.
    pub fn present_tree_scoped(
        &mut self,
        id: UiTreeId,
        surface: &dyn UiSurface,
        tree: &UiTree,
        frame: &UiTreeFrame,
        painter: &UiScopedPainter<'_>,
    ) {
        self.present_tree(
            id,
            surface,
            tree,
            frame,
            Some(&|surface, ctx| painter(&ctx.painter(surface), ctx)),
        );
    }

    pub fn capture_tree(
        &mut self,
        id: UiTreeId,
        tree: &UiTree,
        frame: &UiTreeFrame,
        pass: UiInspectionPass,
    ) {
        let nodes = match pass {
            UiInspectionPass::Painted => tree.inspect_frame(frame),
            UiInspectionPass::InputOnly => tree.inspect_input_frame(frame),
        };
        self.push_tree(UiTreeInspection { id, nodes });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::surface::mock::MockUiSurface;
    use crate::ui::{ControlKind, UiNode};

    #[test]
    fn presenting_and_collecting_uses_the_same_prepared_bounds() {
        let mut node = UiNode::new(
            1,
            "preview",
            UiRect::new(0., 0., 20., 10.),
            ControlKind::Static,
        );
        node.custom_paint = true;
        let tree = UiTree::from_roots(vec![node]);
        let frame = tree.artwork_frame([8., 9.], 2., None, None);
        let normal = MockUiSurface::new();
        let inspected = MockUiSurface::new();
        let painter = |surface: &dyn UiSurface, ctx: super::super::UiPaintContext| {
            surface.draw_symbol(ctx.id, ctx.bounds);
        };
        tree.present_frame(&normal, &frame, Some(&painter), None);
        let mut collector =
            UiInspectionCollector::new(UiScreenId(1), 1, UiRect::new(0., 0., 100., 100.), [1.; 2]);
        collector.layer(UiLayerId(1), "preview", false, |layer| {
            layer.present_tree(UiTreeId(1), &inspected, &tree, &frame, Some(&painter));
        });
        let snapshot = collector.finish();
        assert_eq!(
            snapshot.layers[0].trees[0].nodes[0].bounds,
            UiRect::new(8., 9., 40., 20.)
        );
        assert_eq!(normal.ops().len(), 1);
        assert_eq!(normal.ops(), inspected.ops());
    }

    #[test]
    fn collector_keeps_layer_order_and_does_not_report_input_only_paint() {
        let tree = UiTree::from_roots(vec![UiNode::new(
            1,
            "row",
            UiRect::new(0., 0., 10., 5.),
            ControlKind::Static,
        )]);
        let prepared = tree.artwork_frame([40., 50.], 2., None, None);
        let mut collector = UiInspectionCollector::new(
            UiScreenId(1),
            5,
            UiRect::new(40., 50., 640., 480.),
            [2., 3.],
        );
        collector.layer(UiLayerId(2), "panel", false, |layer| {
            layer.capture_tree(UiTreeId(1), &tree, &prepared, UiInspectionPass::Painted);
        });
        collector.layer(UiLayerId(1), "modal", true, |layer| {
            layer.capture_tree(UiTreeId(1), &tree, &prepared, UiInspectionPass::InputOnly);
            layer.capture_tree(UiTreeId(2), &tree, &prepared, UiInspectionPass::Painted);
        });
        let snapshot = collector.finish();
        assert_eq!(snapshot.layers[0].id, UiLayerId(2));
        let modal = &snapshot.layers[1];
        assert!(modal.modal);
        assert_eq!(modal.trees[0].nodes[0].paint_order, None);
        let painted = &modal.trees[1].nodes[0];
        assert_eq!(painted.paint_order, Some(0));
        assert_eq!(painted.bounds, UiRect::new(40., 50., 20., 10.));
        assert_eq!(
            snapshot.framebuffer_bounds(painted.bounds),
            UiRect::new(80., 150., 40., 30.)
        );
        let local = UiRect::new(2., 4., 10., 5.);
        let screen = UiInspectionSpace::Local {
            origin: [40., 50.],
            scale: [2., 3.],
        }
        .project(local);
        assert_eq!(screen, UiRect::new(44., 62., 20., 15.));
        assert_eq!(UiInspectionSpace::Screen.project(screen), screen);
    }

    #[test]
    fn composed_inspection_resolves_logical_owners_instead_of_positions() {
        let target = UiInspectionTarget {
            screen: UiScreenId(1),
            layer: UiLayerId(2),
            tree: UiTreeId(3),
            node: 4,
            binding: Some(5),
        };
        let inspect = |id, binding, origin| {
            let mut node = UiNode::new(
                target.node,
                "row",
                UiRect::new(0., 0., 10., 5.),
                ControlKind::Static,
            );
            node.set_binding_key(Some(binding));
            let tree = UiTree::from_roots(vec![node]);
            let frame = tree.artwork_frame(origin, 1., None, None);
            UiTreeInspection::from_frame(id, &tree, &frame)
        };
        let layer = |id, trees| UiLayerInspection {
            id,
            name: "same display name".into(),
            modal: false,
            trees,
        };
        let other_tree = || inspect(UiTreeId(6), 5, [0., 0.]);
        let mut frame = UiInspectionFrame {
            screen: target.screen,
            frame_id: 1,
            viewport: UiRect::new(0., 0., 800., 600.),
            framebuffer_scale: [2., 2.],
            layers: vec![
                layer(UiLayerId(7), vec![inspect(target.tree, 5, [10., 10.])]),
                layer(
                    target.layer,
                    vec![other_tree(), inspect(target.tree, 5, [20., 30.])],
                ),
            ],
        };
        assert_eq!(
            frame.node(target).unwrap().bounds,
            UiRect::new(20., 30., 10., 5.)
        );
        let mut highlight = UiInspectionHighlight::default();
        assert!(highlight.select(&frame, target));

        frame.layers.swap(0, 1);
        let mut moved = inspect(target.tree, 5, [40., 50.]);
        moved.nodes[0].enabled = false;
        frame.layers[0].trees = vec![moved, other_tree()];
        frame.frame_id += 1;
        frame.viewport = UiRect::new(10., 20., 640., 480.);
        frame.framebuffer_scale = [1., 3.];
        let node = highlight.update(&frame).unwrap();
        assert_eq!(highlight.target(), Some(target));
        assert!(!node.enabled, "disabled controls can still be inspected");
        assert_eq!(node.bounds, UiRect::new(40., 50., 10., 5.));
        assert_eq!(
            frame.framebuffer_bounds(node.bounds),
            UiRect::new(40., 150., 10., 15.)
        );

        frame.layers[0].trees[0] = inspect(target.tree, 8, [40., 50.]);
        assert!(frame.node(target).is_none(), "rebound row");
        frame.layers[0].trees[0] = inspect(UiTreeId(9), 5, [40., 50.]);
        assert!(frame.node(target).is_none(), "replaced tree owner");
        frame.layers[0].trees[0] = inspect(target.tree, 5, [40., 50.]);
        frame.screen = UiScreenId(10);
        assert!(frame.node(target).is_none(), "replaced screen owner");
    }

    #[test]
    fn pick_prefers_frontmost_tree_and_does_not_cross_a_modal() {
        let art = UiTree::from_roots(vec![UiNode::new(
            1,
            "art",
            UiRect::new(0., 0., 40., 40.),
            ControlKind::Static,
        )]);
        let frame = art.artwork_frame([0.; 2], 1., None, None);
        let mut collector =
            UiInspectionCollector::new(UiScreenId(1), 1, UiRect::new(0., 0., 100., 100.), [1.; 2]);
        collector.layer(UiLayerId(1), "underlying", false, |layer| {
            layer.capture_tree(UiTreeId(1), &art, &frame, UiInspectionPass::Painted);
        });
        collector.layer(UiLayerId(2), "modal", true, |layer| {
            let shifted = art.artwork_frame([20., 20.], 1., None, None);
            layer.capture_tree(UiTreeId(1), &art, &shifted, UiInspectionPass::Painted);
            layer.capture_tree(UiTreeId(2), &art, &shifted, UiInspectionPass::Painted);
        });
        let mut snapshot = collector.finish();
        let space = UiInspectionSpace::Screen;
        assert_eq!(snapshot.pick([30., 30.], space).unwrap().tree, UiTreeId(2));
        assert_eq!(snapshot.pick([10., 10.], space), None);
        let front = &mut snapshot.layers[1].trees[1].nodes[0];
        front.bounds = UiRect::new(90., 20., 40., 40.);
        assert_eq!(snapshot.pick([105., 30.], space), None);
        assert_eq!(snapshot.pick([30., 30.], space).unwrap().tree, UiTreeId(1));
    }

    #[test]
    fn highlight_drops_invalid_targets_without_reselecting_them() {
        let target = UiInspectionTarget {
            screen: UiScreenId(1),
            layer: UiLayerId(2),
            tree: UiTreeId(3),
            node: 4,
            binding: Some(5),
        };
        let mut node = UiNode::new(
            target.node,
            "row",
            UiRect::new(0., 0., 10., 5.),
            ControlKind::Static,
        );
        node.set_binding_key(target.binding);
        let tree = UiTree::from_roots(vec![node]);
        let prepared = tree.artwork_frame([0.; 2], 1., None, None);
        let mut collector =
            UiInspectionCollector::new(target.screen, 1, UiRect::new(0., 0., 640., 480.), [1.; 2]);
        collector.layer(target.layer, "list", false, |layer| {
            layer.capture_tree(target.tree, &tree, &prepared, UiInspectionPass::Painted);
        });
        let frame = collector.finish();

        let invalidations: [(&str, fn(&mut UiInspectionFrame)); 7] = [
            ("hidden", |f| f.layers[0].trees[0].nodes[0].visible = false),
            ("empty bounds", |f| {
                f.layers[0].trees[0].nodes[0].bounds.width = 0.
            }),
            ("removed node", |f| f.layers[0].trees[0].nodes.clear()),
            ("rebound", |f| {
                f.layers[0].trees[0].nodes[0].binding_key = Some(6)
            }),
            ("replaced tree", |f| f.layers[0].trees[0].id = UiTreeId(6)),
            ("replaced layer", |f| f.layers[0].id = UiLayerId(6)),
            ("replaced screen", |f| f.screen = UiScreenId(6)),
        ];
        let mut highlight = UiInspectionHighlight::default();
        for (reason, invalidate) in invalidations {
            let mut next = frame.clone();
            next.frame_id += 1;
            invalidate(&mut next);
            assert!(highlight.select(&frame, target));
            assert!(!highlight.select(&next, target), "{reason}");
            assert_eq!(highlight.target(), Some(target), "{reason}");
            assert!(highlight.update(&next).is_none(), "{reason}");
            assert_eq!(highlight.target(), None, "{reason}");
            assert!(highlight.update(&frame).is_none(), "{reason}");
        }

        assert!(highlight.select(&frame, target));
        highlight.clear();
        assert!(highlight.update(&frame).is_none());
    }
}
