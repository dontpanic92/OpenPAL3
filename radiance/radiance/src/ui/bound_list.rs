use std::ops::Range;

use super::UiTree;

pub(super) fn max_first(len: usize, capacity: usize) -> usize {
    len.saturating_sub(capacity)
}

pub(super) fn visible_range(first: usize, len: usize, capacity: usize) -> Range<usize> {
    let first = first.min(max_first(len, capacity));
    first..first + capacity.min(len - first)
}

/// One authored row control and its current position in the data source.
#[derive(Clone, Copy, Debug)]
pub struct UiBoundRow {
    pub index: usize,
    pub control: u32,
    pub item: Option<usize>,
}

/// A scrolling window over data bound to a fixed set of retained controls.
/// Row artwork, selection and activation policy remain with the caller.
#[derive(Clone, Debug)]
pub struct UiBoundList {
    controls: Vec<u32>,
}

impl UiBoundList {
    pub fn new(controls: impl IntoIterator<Item = u32>) -> Self {
        Self {
            controls: controls.into_iter().collect(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.controls.len()
    }

    pub fn max_first(&self, len: usize) -> usize {
        max_first(len, self.capacity())
    }

    pub fn visible_range(&self, first: usize, len: usize) -> Range<usize> {
        visible_range(first, len, self.capacity())
    }

    /// Bind before updating the tree; resolve its events before rebinding.
    /// The callback may update each row's content even when it has no item.
    pub fn bind(
        &self,
        tree: &mut UiTree,
        first: usize,
        len: usize,
        sync_row: impl FnMut(&mut UiTree, UiBoundRow) -> Option<u64>,
    ) {
        self.bind_range(tree, self.visible_range(first, len), sync_row);
    }

    /// Bind an already-clipped data range without shifting its start to fill the
    /// viewport. Pixel-scrolled lists can have partial rows at either edge.
    pub fn bind_range(
        &self,
        tree: &mut UiTree,
        mut visible: Range<usize>,
        mut sync_row: impl FnMut(&mut UiTree, UiBoundRow) -> Option<u64>,
    ) {
        for (index, &control) in self.controls.iter().enumerate() {
            let item = visible.next();
            let key = sync_row(
                tree,
                UiBoundRow {
                    index,
                    control,
                    item,
                },
            );
            tree.node_mut(control)
                .expect("bound list requires its authored row control")
                .set_binding_key(item.and(key));
        }
    }

    /// Resolve a row control to the identity that was bound for this frame.
    pub fn binding(&self, tree: &UiTree, control: u32) -> Option<u64> {
        if !self.controls.contains(&control) {
            return None;
        }
        tree.node(control)?.binding_key()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{ControlKind, UiNode, UiRect};

    #[test]
    fn shifting_and_shrinking_the_window_rebinds_controls_without_stale_identity() {
        let mut tree = UiTree::from_roots(
            [10, 20, 30]
                .map(|id| UiNode::new(id, "row", UiRect::default(), ControlKind::Static))
                .to_vec(),
        );
        let list = UiBoundList::new([10, 20]);
        tree.node_mut(30).unwrap().set_binding_key(Some(999));

        let mut synced = Vec::new();
        list.bind(&mut tree, usize::MAX, 4, |_, row| {
            synced.push((row.index, row.control, row.item));
            row.item.map(|item| 100 + item as u64)
        });
        assert_eq!(synced, [(0, 10, Some(2)), (1, 20, Some(3))]);
        assert_eq!(list.binding(&tree, 20), Some(103));
        assert_eq!(list.binding(&tree, 30), None);

        list.bind(&mut tree, 2, 1, |_, row| {
            if row.control == 20 {
                assert_eq!(row.item, None);
            }
            Some(200)
        });
        assert_eq!(list.binding(&tree, 10), Some(200));
        assert_eq!(list.binding(&tree, 20), None);

        list.bind_range(&mut tree, 3..4, |_, row| {
            row.item.map(|item| 100 + item as u64)
        });
        assert_eq!(list.binding(&tree, 10), Some(103));
        assert_eq!(list.binding(&tree, 20), None);
    }
}
