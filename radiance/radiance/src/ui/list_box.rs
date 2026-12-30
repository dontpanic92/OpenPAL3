use std::ops::Range;

use super::bound_list::visible_range;
use super::tree::WidgetInput;
use super::{
    ControlKind, ListBoxRow, UiEvent, UiNode, UiPointer, UiRect, UiSurface, render_list_box,
};

/// Resolves visible row indices into source entries without expanding repeated rows.
/// A nonempty `ends` contains one exclusive cumulative row end per entry.
#[derive(Clone, Copy)]
pub struct ListBoxRows<'a> {
    entries: usize,
    ends: &'a [usize],
}

impl<'a> ListBoxRows<'a> {
    pub fn new(entries: usize, ends: &'a [usize]) -> Self {
        Self { entries, ends }
    }

    pub fn row_count(self) -> usize {
        self.ends.last().copied().unwrap_or(self.entries)
    }

    /// Returns the source entry and the offset within its run.
    pub fn binding(self, row: usize) -> Option<(usize, usize)> {
        if self.ends.is_empty() {
            return (row < self.entries).then_some((row, 0));
        }
        let entry = self.ends.partition_point(|&end| end <= row);
        if entry >= self.ends.len() || entry >= self.entries {
            return None;
        }
        let start = entry.checked_sub(1).map_or(0, |prev| self.ends[prev]);
        Some((entry, row - start))
    }
}

pub(super) fn capacity(height: f32, row_height: f32, visible_rows: Option<usize>) -> usize {
    visible_rows
        .unwrap_or_else(|| (height / row_height.max(1.0)).floor() as usize)
        .max(1)
}

pub(super) struct ListBoxFrame {
    rect: UiRect,
    visible: Range<usize>,
    pitch: f32,
    has_fixed_pitch: bool,
    hovered: Option<usize>,
    pub(super) pointer: UiPointer,
}

impl ListBoxFrame {
    pub(super) fn layout(
        node: &UiNode,
        rect: UiRect,
        scale: f32,
        enabled: bool,
        input: WidgetInput,
    ) -> Self {
        let ControlKind::ListBox {
            items,
            row_ends,
            row_height,
            visible_rows,
            row_pitch,
            scroll,
            ..
        } = &node.kind
        else {
            unreachable!("list layout requires a list box");
        };
        let capacity = capacity(node.rect.height, *row_height, *visible_rows);
        let len = ListBoxRows::new(items.len(), row_ends).row_count();
        let visible = visible_range(*scroll, len, capacity);
        let pitch = row_pitch.map(|pitch| pitch * scale).unwrap_or_else(|| {
            if let Some(visible) = visible_rows {
                rect.height / (*visible).max(1) as f32
            } else {
                (*row_height * scale).max(1.0)
            }
        });
        let mut frame = Self {
            rect,
            visible,
            pitch,
            has_fixed_pitch: row_pitch.is_some(),
            hovered: None,
            pointer: UiPointer {
                clicked: enabled && input.pressed,
                down: enabled && input.held,
                released: enabled && input.released,
                ..if enabled && input.over(rect) {
                    UiPointer::new([input.x, input.y], false, false)
                } else {
                    UiPointer::disabled()
                }
            },
        };
        if enabled {
            let hovered = frame
                .rows()
                .find_map(|(index, bounds)| input.over(bounds).then_some(index));
            frame.hovered = hovered;
        }
        frame
    }

    pub(super) fn update(
        node: &mut UiNode,
        rect: UiRect,
        scale: f32,
        enabled: bool,
        input: WidgetInput,
        events: &mut Vec<UiEvent>,
    ) -> Self {
        let frame = Self::layout(node, rect, scale, enabled, input);
        let ControlKind::ListBox {
            selected,
            scroll,
            click_sound,
            activate_on_click,
            ..
        } = &mut node.kind
        else {
            unreachable!("list interaction requires a list box");
        };
        *scroll = frame.visible.start;

        if let Some(row) = frame.hovered {
            if input.pressed {
                if let Some(sound_id) = *click_sound {
                    events.push(UiEvent::SoundRequested { sound_id });
                }
                if *selected != Some(row) {
                    *selected = Some(row);
                    events.push(UiEvent::ListSelectionChanged {
                        id: node.id,
                        name: node.name.clone(),
                        row,
                    });
                }
            }
            if (input.pressed && *activate_on_click)
                || (input.double_clicked && !*activate_on_click)
            {
                *selected = Some(row);
                events.push(UiEvent::ListActivated {
                    id: node.id,
                    name: node.name.clone(),
                    row,
                });
            }
        }
        frame
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = (usize, UiRect)> + '_ {
        self.visible
            .clone()
            .enumerate()
            .map(|(offset, index)| {
                let y = self.rect.y + offset as f32 * self.pitch;
                let rect = UiRect::new(self.rect.x, y, self.rect.width, self.pitch);
                (index, rect)
            })
            .take_while(|(_, row)| {
                self.has_fixed_pitch || row.y + row.height <= self.rect.y + self.rect.height + 0.5
            })
    }

    pub(super) fn paint(&self, node: &UiNode, surface: &dyn UiSurface, scale: f32) {
        let ControlKind::ListBox {
            items,
            row_ends,
            selected,
            style,
            ..
        } = &node.kind
        else {
            unreachable!("list painting requires a list box");
        };
        let bindings = ListBoxRows::new(items.len(), row_ends);
        let rows = self.rows().map(|(index, _)| {
            let (label_index, _) = bindings.binding(index).expect("visible list-box row");
            ListBoxRow {
                label: items[label_index].as_str(),
                selected: *selected == Some(index),
                hovered: self.hovered == Some(index),
            }
        });
        render_list_box(
            surface,
            self.rect,
            style,
            self.pitch,
            node.caption_style.font_size * scale,
            scale,
            rows,
        );
    }
}
