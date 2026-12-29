use crosscom::ComRc;
use radiance::ui::{UiEvent, UiNodeInspection, UiRect, UiTree, UiTreeFrame};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::build_ui_tree;

use super::{ActionCursor, IPal4MenuState, MenuFrameContext, NativeLayout, Rect};
use crate::openpal4::native_ui::{group_nodes, paint_region};

const FIRST_CARD: u32 = 0x10000;
const FIRST_METER: u32 = FIRST_CARD + 4;
const METERS: [(&str, i32, i32, &str); 3] = [
    ("StaticHp", 1, 2, "ImgHp"),
    ("StaticRage", 16, 17, "ImgRage"),
    ("StaticMp", 3, 4, "ImgMp"),
];

pub(super) enum TargetAction {
    Close,
    Choose(i32),
}

pub(super) struct TargetFrame {
    controls: Option<UiTreeFrame>,
    meters: [[Option<(String, f32)>; 3]; 4],
}

pub(super) struct TargetSelector {
    art: NativeLayout,
    tree: Option<UiTree>,
    keyboard: bool,
}

impl Default for TargetSelector {
    fn default() -> Self {
        Self {
            art: NativeLayout(None),
            tree: None,
            keyboard: false,
        }
    }
}

impl TargetSelector {
    pub(super) fn install(&mut self, layout: Option<ComRc<IUiLayoutHandle>>) {
        self.art = NativeLayout(layout);
        self.tree = self.art.0.as_ref().map(|layout| {
            let mut nodes = build_ui_tree(layout).roots().to_vec();
            for role in 0..4 {
                let panel = format!("PanelRole{role}");
                let bounds = self.art.rect(&panel);
                let ancestors = [
                    self.art.find(&panel),
                    self.art.find(&format!("BtnRole{role}")),
                ];
                let card_id = FIRST_CARD + role;
                group_nodes(
                    &mut nodes,
                    card_id,
                    &format!("ItemTargetRole{role}"),
                    bounds,
                    |node| {
                        ancestors
                            .iter()
                            .flatten()
                            .any(|&id| self.art.is_under(node.id, id))
                    },
                );
                let card = nodes.iter_mut().find(|node| node.id == card_id).unwrap();
                for (i, (label, _, _, gauge)) in METERS.iter().enumerate() {
                    for (offset, name) in [label, gauge].into_iter().enumerate() {
                        let name = format!("{name}{role}");
                        let rect = self.art.rect(&name).relative_to(bounds);
                        let suffix = if offset == 0 { "Value" } else { "Mask" };
                        let mut node = paint_region(
                            FIRST_METER + role * 6 + i as u32 * 2 + offset as u32,
                            &format!("{name}{suffix}"),
                            rect,
                        );
                        node.clip_custom_paint = false;
                        card.children.push(node);
                    }
                }
            }
            UiTree::from_roots(nodes)
        });
    }

    pub(super) fn reset_capture(&mut self) {
        if let Some(tree) = &mut self.tree {
            tree.reset_pointer();
        }
    }

    pub(super) fn reset_focus(&self, game: &ComRc<IPal4MenuState>, cursor: &mut ActionCursor) {
        cursor.focus = (0..4).find(|&role| game.member_present(role)).unwrap_or(-1);
        cursor.pointer = None;
    }

    pub(super) fn open(&mut self, game: &ComRc<IPal4MenuState>, cursor: &mut ActionCursor) {
        self.reset_focus(game, cursor);
        self.keyboard = false;
    }

    pub(super) fn tick(
        &mut self,
        game: &ComRc<IPal4MenuState>,
        input: &ComRc<IInputService>,
        cursor: &mut ActionCursor,
    ) -> Option<i32> {
        if input.key_pressed(39) || input.key_pressed(41) {
            let direction = if input.key_pressed(39) { -1 } else { 1 };
            let mut candidate = cursor.focus;
            for _ in 0..4 {
                candidate = (candidate + direction + 4) % 4;
                if game.member_present(candidate) {
                    cursor.focus = candidate;
                    break;
                }
            }
            self.keyboard = true;
        }
        if input.key_pressed(51) {
            self.keyboard = true;
            Some(cursor.focus)
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(super) fn rect(&self, game: &ComRc<IPal4MenuState>, name: &str) -> Rect {
        TargetLayout::new(&self.art, game).rect(name)
    }

    pub(super) fn prepare(
        &mut self,
        context: MenuFrameContext<'_>,
        game: &ComRc<IPal4MenuState>,
        item: i32,
        cursor: &mut ActionCursor,
    ) -> (TargetFrame, Option<TargetAction>) {
        let MenuFrameContext {
            ui,
            origin,
            scale,
            pointer,
            ..
        } = context;
        let layout = TargetLayout::new(&self.art, game);
        let moved = cursor.move_pointer(pointer.x, pointer.y);
        let meters = std::array::from_fn(|role| {
            METERS.map(|(_, field, max, _)| {
                layout.present[role].then(|| {
                    let current = game.member_value(role as i32, field);
                    let maximum = game.member_value(role as i32, max);
                    let fraction = if maximum > 0 {
                        current as f32 / maximum as f32
                    } else {
                        0.
                    };
                    (format!("{current}/{maximum}"), fraction)
                })
            })
        });
        let (controls, events) = if let Some(tree) = &mut self.tree {
            for node in tree.roots_mut() {
                if (FIRST_CARD..FIRST_METER).contains(&node.id) {
                    let role = (node.id - FIRST_CARD) as usize;
                    let bounds = layout.rect(&format!("PanelRole{role}"));
                    node.visible = layout.present[role];
                    node.rect = UiRect::new(bounds.x, bounds.y, bounds.w, bounds.h);
                    for child in &mut node.children {
                        let r = if child.id >= FIRST_METER {
                            let index = (child.id - FIRST_METER) as usize % 6;
                            let (label, _, _, gauge) = METERS[index / 2];
                            layout.rect(&format!(
                                "{}{role}",
                                if index % 2 == 0 { label } else { gauge }
                            ))
                        } else {
                            layout.rect(&child.name)
                        }
                        .relative_to(bounds);
                        child.rect = UiRect::new(r.x, r.y, r.w, r.h);
                    }
                } else {
                    let r = layout.rect(&node.name);
                    node.rect = UiRect::new(r.x, r.y, r.w, r.h);
                }
            }
            let (frame, frame_events) =
                tree.update_frame(ui, origin, [scale; 2], context.screen_pointer(), None);
            if moved || pointer.clicked {
                for role in 0..4 {
                    if tree
                        .node_by_name(&format!("BtnRole{role}"))
                        .is_some_and(|node| frame.root_control_state(node).hovered)
                    {
                        cursor.focus = role;
                        self.keyboard = false;
                        break;
                    }
                }
            }
            for role in 0..4 {
                if let Some(node) = tree.node_by_name_mut(&format!("BtnRole{role}")) {
                    node.focused = self.keyboard && role == cursor.focus;
                }
            }
            for event in &frame_events {
                if let UiEvent::SoundRequested { sound_id } = event {
                    radiance::ui::UiSurface::play_sound(ui, *sound_id);
                }
            }
            (Some(frame), frame_events)
        } else {
            (None, Vec::new())
        };
        let action = if pointer.released {
            events.into_iter().find_map(|event| {
                let UiEvent::Clicked { name, .. } = event else {
                    return None;
                };
                if name == "BtnClose" {
                    return Some(TargetAction::Close);
                }
                let role = target_role(&name)?;
                if layout.present.get(role) == Some(&true) && game.can_target(role as i32, item) {
                    self.keyboard = false;
                    Some(TargetAction::Choose(role as i32))
                } else {
                    None
                }
            })
        } else {
            None
        };
        (TargetFrame { controls, meters }, action)
    }

    pub(super) fn present(
        &self,
        context: MenuFrameContext<'_>,
        frame: &TargetFrame,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) {
        if let (Some(tree), Some(controls)) = (&self.tree, &frame.controls) {
            if let Some(nodes) = inspection {
                *nodes = tree.inspect_frame(controls);
            }
            tree.paint_frame_with(context.ui, controls, &|_, ctx| {
                let i = (ctx.id - FIRST_METER) as usize;
                if let Some((caption, fraction)) = &frame.meters[i / 6][i / 2 % 3] {
                    let card = tree.node(FIRST_CARD + (i / 6) as u32).unwrap();
                    let meter = card.node(ctx.id).unwrap().rect;
                    // Compose before scaling so fractional viewports don't shift snapped text.
                    let rect = Rect {
                        x: card.rect.x + meter.x,
                        y: card.rect.y + meter.y,
                        w: meter.width,
                        h: meter.height,
                    };
                    let painter = context.painter();
                    if i % 2 == 0 {
                        painter.label(rect, caption, 0., false);
                    } else {
                        painter.mask_gauge(rect, *fraction);
                    }
                }
            });
        }
    }
}

fn target_role(name: &str) -> Option<usize> {
    name.strip_prefix("BtnRole")?.parse().ok()
}

fn role_control(name: &str) -> Option<usize> {
    (0..4).find(|role| name == format!("PanelRole{role}") || name == format!("BtnRole{role}"))
}

struct TargetLayout<'a> {
    art: &'a NativeLayout,
    present: [bool; 4],
    first: usize,
    count: usize,
}

impl<'a> TargetLayout<'a> {
    fn new(art: &'a NativeLayout, game: &ComRc<IPal4MenuState>) -> Self {
        let present = std::array::from_fn(|role| game.member_present(role as i32));
        let count = present.iter().filter(|&&present| present).count();
        Self {
            art,
            present,
            first: usize::from(count < 3),
            count,
        }
    }

    fn rect(&self, name: &str) -> Rect {
        let art = self.art;
        let r = art.rect(name);
        let Some(handle) = &art.0 else { return r };
        let Some(mut node) = art.find(name) else {
            return r;
        };
        while node >= 0 {
            let ancestor = handle.window_name(node);
            if ancestor == "PanelClose" && self.count > 0 {
                let left = art.rect(&format!("PanelRole{}", self.first));
                let right = art.rect(&format!("PanelRole{}", self.first + self.count - 1));
                let close = art.rect("PanelClose");
                return Rect {
                    x: r.x + (left.x + right.x + right.w - close.w) / 2. - close.x,
                    ..r
                };
            }
            if let Some(role) = role_control(ancestor) {
                let slot = self.first
                    + self.present[..role]
                        .iter()
                        .filter(|&&present| present)
                        .count();
                let from = art.rect(ancestor);
                let to = art.rect(&if ancestor.starts_with("PanelRole") {
                    format!("PanelRole{slot}")
                } else {
                    format!("BtnRole{slot}")
                });
                return Rect {
                    x: r.x + to.x - from.x,
                    y: r.y + to.y - from.y,
                    ..r
                };
            }
            node = handle.window_parent(node);
        }
        r
    }
}
