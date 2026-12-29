use crosscom::ComRc;
use radiance::ui::{UiEvent, UiNodeInspection, UiRect, UiTree, UiTreeFrame};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::build_ui_tree;

use super::{ActionCursor, IPal4MenuState, MenuFrameContext, NativeLayout, Rect};

pub(super) enum TargetAction {
    Close,
    Choose(i32),
}

pub(super) struct TargetFrame {
    controls: Option<UiTreeFrame>,
    meters: Vec<(Rect, String, Rect, f32)>,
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
        self.tree = layout.as_ref().map(build_ui_tree);
        self.art = NativeLayout(layout);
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
        let meters: Vec<_> = (0..4)
            .filter(|&role| layout.present[role])
            .flat_map(|role| {
                [
                    ("StaticHp", 1, 2, "ImgHp"),
                    ("StaticRage", 16, 17, "ImgRage"),
                    ("StaticMp", 3, 4, "ImgMp"),
                ]
                .map(|(label, field, max, gauge)| {
                    let current = game.member_value(role as i32, field);
                    let maximum = game.member_value(role as i32, max);
                    let fraction = if maximum > 0 {
                        current as f32 / maximum as f32
                    } else {
                        0.
                    };
                    (
                        layout.rect(&format!("{label}{role}")),
                        format!("{current}/{maximum}"),
                        layout.rect(&format!("{gauge}{role}")),
                        fraction,
                    )
                })
            })
            .collect();
        let (controls, events) = if let (Some(tree), Some(handle)) = (&mut self.tree, &self.art.0) {
            for node in tree.roots_mut() {
                let mut ancestor = node.id as i32;
                node.visible = true;
                while ancestor >= 0 {
                    if let Some(role) = role_control(handle.window_name(ancestor))
                        && !layout.present[role]
                    {
                        node.visible = false;
                        break;
                    }
                    ancestor = handle.window_parent(ancestor);
                }
                let r = layout.rect(&node.name);
                node.rect = UiRect::new(r.x, r.y, r.w, r.h);
            }
            let (frame, frame_events) =
                tree.update_frame(ui, origin, [scale; 2], context.screen_pointer(), None);
            if moved || pointer.clicked {
                for node in tree.roots() {
                    if frame.root_control_state(node).hovered
                        && let Some(role) = target_role(&node.name)
                    {
                        cursor.focus = role as i32;
                        self.keyboard = false;
                        break;
                    }
                }
            }
            for node in tree.roots_mut() {
                node.focused =
                    self.keyboard && target_role(&node.name) == Some(cursor.focus as usize);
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
            tree.paint_frame(context.ui, controls);
        }
        let painter = context.painter();
        for (label, caption, gauge, fraction) in &frame.meters {
            painter.label(*label, caption, 0., false);
            painter.mask_gauge(*gauge, *fraction);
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
