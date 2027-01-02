use std::collections::HashMap;

use imgui::{Condition, MouseButton, TreeNodeFlags, Ui, WindowFlags};

use super::{
    UiInspectionFrame, UiInspectionHighlight, UiInspectionSpace, UiInspectionTarget,
    UiNodeInspection, UiRect,
};

const BOUNDS_COLOR: [f32; 4] = [1., 0.25, 0.8, 1.];
const HIT_COLOR: [f32; 4] = [0.2, 0.85, 1., 1.];
const CLIP_COLOR: [f32; 4] = [1., 0.75, 0.2, 1.];

/// Local tooling for an already collected retained UI snapshot. The host owns
/// the open state and only needs to collect snapshots while the tool is open.
#[derive(Default)]
pub struct UiInspector {
    highlight: UiInspectionHighlight,
    pick: PickState,
}

#[derive(Default, PartialEq, Eq)]
enum PickState {
    #[default]
    Idle,
    Armed,
    UntilRelease,
}

impl UiInspector {
    /// Display the snapshot without taking pointer input from the presentation.
    pub fn draw_passive(ui: &Ui, frame: &UiInspectionFrame) {
        Self::default().draw_window(ui, Some(frame), false);
    }

    pub fn select(&mut self, frame: &UiInspectionFrame, target: UiInspectionTarget) -> bool {
        self.highlight.select(frame, target)
    }

    pub fn selected(&self) -> Option<UiInspectionTarget> {
        self.highlight.target()
    }

    /// Arm a one-shot pick from the next left press outside the inspector.
    pub fn arm_pick(&mut self) {
        if self.pick == PickState::Idle {
            self.pick = PickState::Armed;
        }
    }

    /// Check before updating the inspected UI, so neither the pick's press
    /// nor its release can reach gameplay. Draw the inspector later that frame.
    pub fn blocks_pointer(&self) -> bool {
        self.pick != PickState::Idle
    }

    /// Render after the inspected presentation, in the same logical coordinate
    /// space. Submit `None` when no presentation is available.
    pub fn draw(&mut self, ui: &Ui, frame: Option<&UiInspectionFrame>) {
        self.draw_in_space(ui, frame, UiInspectionSpace::Screen);
    }

    /// Like [`Self::draw`], with an explicit transform from snapshot coordinates
    /// to ImGui logical coordinates. Details still report snapshot coordinates.
    pub fn draw_in_space(
        &mut self,
        ui: &Ui,
        frame: Option<&UiInspectionFrame>,
        to_imgui: UiInspectionSpace,
    ) {
        self.draw_with_pick_region(ui, frame, to_imgui, !ui.io().want_capture_mouse);
    }

    /// For retained content embedded in an ImGui window, use that window's
    /// clipped hover region instead of the global ImGui mouse-capture flag.
    pub fn draw_with_pick_region(
        &mut self,
        ui: &Ui,
        frame: Option<&UiInspectionFrame>,
        to_imgui: UiInspectionSpace,
        pointer_over_presentation: bool,
    ) {
        if let Some(frame) = frame {
            self.highlight.update(frame);
            match self.pick {
                PickState::Armed
                    if pointer_over_presentation && ui.is_mouse_clicked(MouseButton::Left) =>
                {
                    self.pick = PickState::UntilRelease;
                    if let Some(target) = frame.pick(ui.io().mouse_pos, to_imgui) {
                        self.select(frame, target);
                    } else {
                        self.highlight.clear();
                    }
                }
                PickState::UntilRelease if !ui.is_mouse_down(MouseButton::Left) => {
                    self.pick = PickState::Idle;
                }
                _ => {}
            }
        } else {
            self.highlight.clear();
            if self.pick == PickState::Armed
                || self.pick == PickState::UntilRelease && !ui.is_mouse_down(MouseButton::Left)
            {
                self.pick = PickState::Idle;
            }
        }
        self.draw_window(ui, frame, true);
        if let Some(node) = frame
            .zip(self.selected())
            .and_then(|(frame, target)| frame.node(target))
        {
            draw_bounds(ui, to_imgui.project(node.bounds), BOUNDS_COLOR);
            if let Some(bounds) = node.hit_bounds {
                draw_bounds(ui, to_imgui.project(bounds), HIT_COLOR);
            }
            if let Some(clip) = node.custom_paint_clip {
                draw_bounds(ui, to_imgui.project(clip), CLIP_COLOR);
            }
        }
    }

    fn draw_window(&mut self, ui: &Ui, frame: Option<&UiInspectionFrame>, interactive: bool) {
        let title = if interactive {
            "Retained UI inspector"
        } else {
            "Retained UI inspector (read-only)"
        };
        let flags = if interactive {
            WindowFlags::empty()
        } else {
            WindowFlags::NO_INPUTS
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_FOCUS_ON_APPEARING
        };
        ui.window(title)
            .flags(flags)
            .size([420., 560.], Condition::FirstUseEver)
            .build(|| {
                let Some(frame) = frame else {
                    ui.text("No retained UI snapshot");
                    return;
                };
                ui.text(format!(
                    "Screen {} / frame {}",
                    frame.screen.0, frame.frame_id
                ));
                ui.text(format!("Viewport: {}", rect_text(frame.viewport)));
                if interactive {
                    if ui.button("Clear selection") {
                        self.highlight.clear();
                    }
                    ui.same_line();
                    if self.pick == PickState::Armed {
                        if ui.button("Cancel pick") {
                            self.pick = PickState::Idle;
                        }
                    } else if ui.button("Pick widget") {
                        self.arm_pick();
                    }
                } else if let Some(node) = frame
                    .layers
                    .iter()
                    .rev()
                    .flat_map(|layer| layer.trees.iter().rev())
                    .flat_map(|tree| tree.nodes.iter().rev())
                    .find(|node| node.visible && node.hovered)
                {
                    draw_details(ui, node);
                    ui.separator();
                }
                let _screen_id = ui.push_id(frame.screen.0.to_string());
                for layer in &frame.layers {
                    let label = if layer.modal {
                        format!("{} (modal)", layer.name)
                    } else {
                        layer.name.clone()
                    };
                    ui.tree_node_config(format!("{label}###layer{}", layer.id.0))
                        .default_open(true)
                        .build(|| {
                            for tree in &layer.trees {
                                ui.tree_node_config(format!("Tree {}", tree.id.0))
                                    .default_open(true)
                                    .build(|| {
                                        let mut children = HashMap::<_, Vec<_>>::new();
                                        for node in &tree.nodes {
                                            children.entry(node.parent).or_default().push(node);
                                        }
                                        let target = UiInspectionTarget {
                                            screen: frame.screen,
                                            layer: layer.id,
                                            tree: tree.id,
                                            node: 0,
                                            binding: None,
                                        };
                                        self.draw_nodes(
                                            ui,
                                            frame,
                                            &children,
                                            None,
                                            target,
                                            interactive,
                                        );
                                    });
                            }
                        });
                }
                if let Some(node) = self.selected().and_then(|target| frame.node(target)) {
                    ui.separator();
                    draw_details(ui, node);
                }
            });
    }

    fn draw_nodes(
        &mut self,
        ui: &Ui,
        frame: &UiInspectionFrame,
        children: &HashMap<Option<u32>, Vec<&UiNodeInspection>>,
        parent: Option<u32>,
        owner: UiInspectionTarget,
        interactive: bool,
    ) {
        let Some(nodes) = children.get(&parent) else {
            return;
        };
        for node in nodes {
            let target = UiInspectionTarget {
                node: node.id,
                binding: node.binding_key,
                ..owner
            };
            let mut flags = TreeNodeFlags::OPEN_ON_ARROW | TreeNodeFlags::SPAN_FULL_WIDTH;
            flags.set(TreeNodeFlags::LEAF, !children.contains_key(&Some(node.id)));
            flags.set(TreeNodeFlags::SELECTED, self.selected() == Some(target));
            flags.set(TreeNodeFlags::DEFAULT_OPEN, !interactive);
            let name = if node.visible {
                &node.name
            } else {
                &format!("{} (hidden)", node.name)
            };
            let open = ui
                .tree_node_config(format!("{name}###node{}", node.id))
                .flags(flags)
                .push();
            if interactive && ui.is_item_clicked() {
                self.select(frame, target);
            }
            if let Some(_open) = open {
                self.draw_nodes(ui, frame, children, Some(node.id), owner, interactive);
            }
        }
    }
}

fn draw_details(ui: &Ui, node: &UiNodeInspection) {
    ui.text(format!("{} ({})", node.name, node.id));
    ui.text_colored(BOUNDS_COLOR, format!("Bounds: {}", rect_text(node.bounds)));
    if let Some(bounds) = node.hit_bounds {
        ui.text_colored(HIT_COLOR, format!("Hit bounds: {}", rect_text(bounds)));
    }
    if let Some(clip) = node.custom_paint_clip {
        ui.text_colored(
            CLIP_COLOR,
            format!("Custom paint clip: {}", rect_text(clip)),
        );
    }
    ui.text(format!(
        "Participation: {:?} / paint order: {:?}",
        node.participation, node.paint_order
    ));
    ui.text(format!("Binding: {:?}", node.binding_key));
    ui.text(format!(
        "Visible: {} / enabled: {} / selected: {}",
        node.visible, node.enabled, node.selected
    ));
    ui.text(format!(
        "Hovered: {} / captured: {} / focused: {}",
        node.hovered, node.captured, node.focused
    ));
}

fn rect_text(rect: UiRect) -> String {
    format!(
        "({:.1}, {:.1}) {:.1} x {:.1}",
        rect.x, rect.y, rect.width, rect.height
    )
}

fn draw_bounds(ui: &Ui, rect: UiRect, color: [f32; 4]) {
    ui.get_foreground_draw_list()
        .add_rect(
            [rect.x, rect.y],
            [rect.x + rect.width, rect.y + rect.height],
            color,
        )
        .thickness(2.)
        .build();
}
