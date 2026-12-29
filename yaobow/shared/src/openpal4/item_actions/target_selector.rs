use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiNodeInspection, UiPointer, UiRect, UiTree},
};
use radiance_scripting::comdef::services::{IInputService, IUiLayoutHandle};

use crate::loaders::cegui::ui_tree::build_ui_tree;

use super::{ActionCursor, IPal4MenuState, NativeLayout, Pal4ItemActions, Rect};

pub(super) enum TargetAction {
    Close,
    Choose(i32),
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

    pub(super) fn paint(
        &mut self,
        ui: &ComRc<IUiHost>,
        game: &ComRc<IPal4MenuState>,
        item: i32,
        cursor: &mut ActionCursor,
        [ox, oy]: [f32; 2],
        scale: f32,
        pointer: UiPointer,
        inspection: Option<&mut Vec<UiNodeInspection>>,
    ) -> Option<TargetAction> {
        let layout = TargetLayout::new(&self.art, game);
        let moved = cursor.move_pointer(pointer.x, pointer.y);
        for role in 0..4 {
            if layout.present[role]
                && (moved || pointer.clicked)
                && layout
                    .rect(&format!("BtnRole{role}"))
                    .contains(pointer.x, pointer.y)
            {
                cursor.focus = role as i32;
                self.keyboard = false;
            }
        }
        let mut events = Vec::new();
        if let (Some(tree), Some(handle)) = (&mut self.tree, &self.art.0) {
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
                node.focused = self.keyboard
                    && (0..4).contains(&cursor.focus)
                    && node.name == format!("BtnRole{}", cursor.focus);
            }
            let (frame, frame_events) = tree.update_frame(
                ui,
                [ox, oy],
                [scale; 2],
                UiPointer {
                    x: ox + pointer.x * scale,
                    y: oy + pointer.y * scale,
                    ..pointer
                },
                None,
            );
            if let Some(nodes) = inspection {
                *nodes = tree.inspect_frame(&frame);
            }
            for event in &frame_events {
                if let UiEvent::SoundRequested { sound_id } = event {
                    radiance::ui::UiSurface::play_sound(ui, *sound_id);
                }
            }
            tree.paint_frame(ui, &frame);
            events = frame_events;
        }
        for role in 0..4 {
            if !layout.present[role] {
                continue;
            }
            for (label, field, max, gauge) in [
                ("StaticHp", 1, 2, "ImgHp"),
                ("StaticRage", 16, 17, "ImgRage"),
                ("StaticMp", 3, 4, "ImgMp"),
            ] {
                let current = game.member_value(role as i32, field);
                let maximum = game.member_value(role as i32, max);
                Pal4ItemActions::text(
                    ui,
                    layout.rect(&format!("{label}{role}")),
                    &format!("{current}/{maximum}"),
                    ox,
                    oy,
                    scale,
                    0.,
                    false,
                );
                let r = layout.rect(&format!("{gauge}{role}"));
                let fraction = if maximum <= 0 {
                    0.
                } else {
                    (current as f32 / maximum as f32).clamp(0., 1.)
                };
                ui.fill_rect(
                    ox + (r.x + r.w * fraction) * scale,
                    oy + r.y * scale,
                    ox + (r.x + r.w) * scale,
                    oy + (r.y + r.h) * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                );
            }
        }
        if !pointer.released {
            return None;
        }
        events.into_iter().find_map(|event| {
            let UiEvent::Clicked { name, .. } = event else {
                return None;
            };
            if name == "BtnClose" {
                return Some(TargetAction::Close);
            }
            let role = name.strip_prefix("BtnRole")?.parse::<usize>().ok()?;
            if layout.present.get(role) == Some(&true) && game.can_target(role as i32, item) {
                self.keyboard = false;
                Some(TargetAction::Choose(role as i32))
            } else {
                None
            }
        })
    }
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
