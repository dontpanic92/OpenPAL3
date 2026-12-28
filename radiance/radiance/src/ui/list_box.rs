use super::tree::WidgetInput;
use super::{ControlKind, ListBoxRow, UiEvent, UiNode, UiRect, UiSurface, render_list_box};

pub(super) struct ListBoxFrame {
    rect: UiRect,
    first: usize,
    count: usize,
    pitch: f32,
    has_fixed_pitch: bool,
    hovered: Option<usize>,
    selected_before: Option<usize>,
    changed_at: Option<usize>,
}

impl ListBoxFrame {
    pub(super) fn update(
        node: &mut UiNode,
        rect: UiRect,
        scale: f32,
        input: WidgetInput,
        events: &mut Vec<UiEvent>,
    ) -> Self {
        let ControlKind::ListBox {
            items,
            row_ends,
            selected,
            row_height,
            visible_rows,
            row_pitch,
            scroll,
            click_sound,
            activate_on_click,
            ..
        } = &mut node.kind
        else {
            unreachable!("list interaction requires a list box");
        };
        let capacity = visible_rows
            .unwrap_or_else(|| {
                (rect.height / (*row_height * scale).max(1.0))
                    .floor()
                    .max(1.0) as usize
            })
            .max(1);
        let len = row_ends.last().copied().unwrap_or(items.len());
        *scroll = (*scroll).min(len.saturating_sub(capacity));
        let pitch = row_pitch.map(|pitch| pitch * scale).unwrap_or_else(|| {
            if let Some(visible) = visible_rows {
                rect.height / (*visible).max(1) as f32
            } else {
                (*row_height * scale).max(1.0)
            }
        });
        let mut frame = Self {
            rect,
            first: *scroll,
            count: capacity.min(len - *scroll),
            pitch,
            has_fixed_pitch: row_pitch.is_some(),
            hovered: None,
            selected_before: *selected,
            changed_at: None,
        };
        if node.enabled {
            let hovered = frame
                .rows()
                .find_map(|(index, bounds)| input.over(bounds).then_some(index));
            frame.hovered = hovered;
        }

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
            if frame.selected_before != *selected {
                frame.changed_at = Some(row);
            }
        }
        frame
    }

    fn rows(&self) -> impl Iterator<Item = (usize, UiRect)> + '_ {
        (0..self.count)
            .map(|offset| {
                let y = self.rect.y + offset as f32 * self.pitch;
                let rect = UiRect::new(self.rect.x, y, self.rect.width, self.pitch);
                (self.first + offset, rect)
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
        let rows = self.rows().map(|(index, _)| {
            let label_index = if row_ends.is_empty() {
                index
            } else {
                row_ends.partition_point(|&end| end <= index)
            };
            // The combined renderer sampled earlier rows before applying the click.
            let selection = if self.changed_at.is_some_and(|row| index < row) {
                self.selected_before
            } else {
                *selected
            };
            ListBoxRow {
                label: items[label_index].as_str(),
                selected: selection == Some(index),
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
