use radiance::ui::{
    ControlKind, UiBoundList, UiEvent, UiNode, UiPointer, UiRect, UiSurface, UiTree,
};

use super::Rect;

pub(super) const ROW_HEIGHT: f32 = 27.;

pub(super) struct InventoryRows {
    tree: UiTree,
    rows: UiBoundList,
}

impl InventoryRows {
    pub(super) fn new() -> Self {
        let controls = 1..=8;
        let tree = UiTree::from_roots(
            controls
                .clone()
                .map(|id| {
                    UiNode::new(
                        id,
                        "InventoryRow",
                        UiRect::default(),
                        ControlKind::Button {
                            selected: false,
                            hover_sound: None,
                            click_sound: None,
                        },
                    )
                })
                .collect(),
        );
        Self {
            tree,
            rows: UiBoundList::new(controls),
        }
    }

    pub(super) fn reset(&mut self) {
        self.tree.reset_pointer();
    }

    pub(super) fn clicked(
        &mut self,
        surface: &dyn UiSurface,
        origin: [f32; 2],
        scale: f32,
        pointer: UiPointer,
        hit: Rect,
        offset: f32,
        first: usize,
        cells: &[(i32, i32)],
    ) -> bool {
        self.rows
            .bind_range(&mut self.tree, first..first + cells.len(), |tree, row| {
                let item = row.item.map(|index| (index, cells[row.index].0));
                let node = tree.node_mut(row.control).expect("retained inventory row");
                let Some((index, id)) = item.filter(|&(_, id)| id > 0) else {
                    node.visible = false;
                    return None;
                };
                let y = hit.y + index as f32 * ROW_HEIGHT - offset;
                let top = y.max(hit.y);
                let bottom = (y + ROW_HEIGHT).min(hit.y + hit.h);
                node.rect = UiRect::new(hit.x, top, hit.w, (bottom - top).max(0.));
                node.visible = node.rect.width > 0. && node.rect.height > 0.;
                Some(id as u64)
            });
        let (_, events) = self
            .tree
            .update_frame(surface, origin, [scale; 2], pointer, None);
        pointer.released
            && events
                .iter()
                .any(|event| matches!(event, UiEvent::Clicked { .. }))
    }
}
