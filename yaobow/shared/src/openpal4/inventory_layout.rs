use radiance::ui::UiNode;

use super::native_ui::{Rect, paint_region};

const ROW_HEIGHT: f32 = 27.;
pub(super) const LIST_BODY: u32 = 0;
pub(super) const LIST_HEADER: u32 = 9;
pub(super) const LIST_SCROLLBAR: u32 = 10;

#[derive(Clone, Copy)]
pub(super) struct InventoryListLayout {
    pub(super) bounds: Rect,
    pub(super) header: Rect,
    pub(super) activation: Rect,
    pub(super) hover: Rect,
    pub(super) paint_clip: Rect,
    up: Rect,
    pub(super) down: Rect,
    track: Rect,
}

impl InventoryListLayout {
    pub(super) fn paint_bounds(self) -> [(u32, Rect); 3] {
        [
            (LIST_HEADER, self.header),
            (LIST_BODY, self.paint_clip),
            (
                LIST_SCROLLBAR,
                Rect {
                    h: self.bounds.h,
                    ..self.up
                },
            ),
        ]
    }

    pub(super) fn paint_nodes(self) -> [UiNode; 3] {
        let [
            (header, header_bounds),
            (body, body_bounds),
            (bar, bar_bounds),
        ] = self.paint_bounds();
        let mut header = paint_region(header, "InventoryListHeader", header_bounds);
        // The separator extends below the clipped column headings.
        header.clip_custom_paint = false;
        let mut scrollbar = paint_region(bar, "InventoryListScrollbar", bar_bounds);
        scrollbar.clip_custom_paint = false;
        [
            header,
            paint_region(body, "InventoryListContent", body_bounds),
            scrollbar,
        ]
    }

    pub(super) fn new(bounds: Rect) -> Self {
        let activation = Rect {
            x: bounds.x + 2.,
            y: bounds.y + 28.,
            w: (bounds.w - 34.).max(0.),
            h: (bounds.h - 26.).max(0.),
        };
        let up = Rect {
            x: bounds.x + bounds.w - 32.,
            y: bounds.y,
            w: 32.,
            h: 24.,
        };
        Self {
            bounds,
            header: Rect {
                x: bounds.x + 2.,
                y: bounds.y + 2.,
                w: (bounds.w - 36.).max(0.),
                h: 22.,
            },
            activation,
            hover: Rect {
                x: bounds.x,
                w: (bounds.w - 32.).max(0.),
                ..activation
            },
            paint_clip: Rect {
                h: (bounds.h - 30.).max(0.),
                ..activation
            },
            up,
            down: Rect {
                y: bounds.y + bounds.h - 23.,
                h: 23.,
                ..up
            },
            track: Rect {
                y: bounds.y + 24.,
                h: (bounds.h - 47.).max(0.),
                ..up
            },
        }
    }

    fn row_offset(row: i32) -> f32 {
        row as f32 * ROW_HEIGHT
    }

    pub(super) fn scroll_limit(self, count: i32) -> f32 {
        (Self::row_offset(count) - self.activation.h).max(0.)
    }

    pub(super) fn scroll_window(self, count: i32, offset: f32) -> (i32, f32) {
        let offset = offset.clamp(0., self.scroll_limit(count));
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = (low + high + 1) / 2;
            if Self::row_offset(middle) <= offset {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        (low, offset)
    }

    pub(super) fn reveal(self, row: i32, offset: f32) -> f32 {
        let top = Self::row_offset(row);
        offset.min(top).max(top + ROW_HEIGHT - self.activation.h)
    }

    fn row_y(self, row: i32, offset: f32) -> f32 {
        self.activation.y + Self::row_offset(row) - offset
    }

    fn row_interaction(self, row: i32, offset: f32) -> (Rect, Rect) {
        let viewport = self.activation;
        let top = self.row_y(row, offset).max(viewport.y);
        let bottom = self
            .row_y(row.saturating_add(1), offset)
            .min(viewport.y + viewport.h);
        let activation = Rect {
            y: top,
            h: (bottom - top).max(0.),
            ..viewport
        };
        let hover = Rect {
            x: self.hover.x,
            w: self.hover.w,
            ..activation
        };
        (activation, hover)
    }

    pub(super) fn row_at(self, first: i32, offset: f32, x: f32, y: f32) -> Option<i32> {
        if !self.hover.contains(x, y) {
            return None;
        }
        let row = ((y - self.activation.y + offset) / ROW_HEIGHT).floor() as i32;
        // Inverting the fractional offset can round across a row seam.
        [row, row.saturating_sub(1), row.saturating_add(1)]
            .into_iter()
            .find(|&index| index >= first && self.row_interaction(index, offset).1.contains(x, y))
    }

    pub(super) fn scrollbar(self, count: i32, offset: f32) -> ScrollbarGeometry {
        let page = self.activation.h;
        let limit = self.scroll_limit(count);
        let height = self
            .track
            .h
            .min(13_f32.max(self.track.h * page / page.max(Self::row_offset(count))));
        ScrollbarGeometry {
            up: self.up,
            down: self.down,
            track: self.track,
            thumb: Rect {
                x: self.track.x + 4.,
                y: self.track.y + (self.track.h - height) * offset / limit.max(1.),
                w: 24.,
                h: height,
            },
            page,
            limit,
        }
    }

    pub(super) fn prepare(
        self,
        first: i32,
        end: i32,
        count: i32,
        offset: f32,
        cells: impl IntoIterator<Item = (i32, i32)>,
    ) -> InventoryListFrame {
        let mut cells = cells.into_iter();
        let rows = (first..end)
            .map(|index| {
                let (activation, hover) = self.row_interaction(index, offset);
                let paint = Rect {
                    y: self.row_y(index, offset) + 2.,
                    h: ROW_HEIGHT,
                    ..self.paint_clip
                };
                InventoryRowFrame {
                    index,
                    cell: cells.next(),
                    activation,
                    hover,
                    paint,
                    separator_y: paint.y + ROW_HEIGHT - 6.,
                }
            })
            .collect();
        InventoryListFrame {
            layout: self,
            scrollbar: self.scrollbar(count, offset),
            first,
            rows,
        }
    }
}

pub(super) struct InventoryListFrame {
    pub(super) layout: InventoryListLayout,
    pub(super) scrollbar: ScrollbarGeometry,
    pub(super) first: i32,
    pub(super) rows: Vec<InventoryRowFrame>,
}

impl InventoryListFrame {
    pub(super) fn pointed_row(&self, x: f32, y: f32) -> Option<&InventoryRowFrame> {
        self.rows.iter().find(|row| row.hover.contains(x, y))
    }
}

pub(super) struct InventoryRowFrame {
    pub(super) index: i32,
    pub(super) cell: Option<(i32, i32)>,
    pub(super) activation: Rect,
    pub(super) hover: Rect,
    pub(super) paint: Rect,
    pub(super) separator_y: f32,
}

impl InventoryRowFrame {
    pub(super) fn text_cells(&self, widths: [f32; 2]) -> [Rect; 2] {
        text_cells(self.paint, widths)
    }
}

pub(super) fn legacy_text_cells(x: f32, y: f32, widths: [f32; 2]) -> [Rect; 2] {
    text_cells(
        Rect {
            x,
            y,
            w: 0.,
            h: ROW_HEIGHT,
        },
        widths,
    )
}

fn text_cells(row: Rect, [name, value]: [f32; 2]) -> [Rect; 2] {
    [
        Rect { w: name, ..row },
        Rect {
            x: row.x + name,
            w: value,
            ..row
        },
    ]
}

pub(super) struct ScrollbarGeometry {
    pub(super) up: Rect,
    pub(super) down: Rect,
    pub(super) track: Rect,
    pub(super) thumb: Rect,
    pub(super) page: f32,
    pub(super) limit: f32,
}

impl ScrollbarGeometry {
    pub(super) fn contains(&self, x: f32, y: f32) -> bool {
        [self.up, self.down, self.track, self.thumb]
            .iter()
            .any(|rect| rect.contains(x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_window_agrees_with_legacy_hover_without_merging_paint_and_hit_bounds() {
        let layout = InventoryListLayout::new(Rect {
            x: 10.,
            y: 20.,
            w: 300.,
            h: 200.,
        });
        let (first, offset) = layout.scroll_window(8, 31.5);
        assert_eq!((first, offset), (1, 31.5));
        let frame = layout.prepare(first, 8, 8, offset, []);

        let first_y = 48.;
        let row = frame.pointed_row(11., first_y).unwrap();
        assert_eq!(row.index, 1);
        assert!(!row.activation.contains(11., first_y));
        assert!(row.activation.contains(12., first_y));
        assert!(frame.pointed_row(12., first_y - 0.5).is_none());
        assert_eq!(row.paint.y, 45.5);

        for (x, y, expected) in [(12., 70.5, 2), (12., 220., 7)] {
            let row = frame.pointed_row(x, y).unwrap();
            assert_eq!(row.index, expected);
            assert_eq!(layout.row_at(first, offset, x, y), Some(expected));
            assert!(row.activation.contains(x, y));
        }
        assert!(!layout.paint_clip.contains(12., 220.));
        assert!(frame.pointed_row(12., 222.).is_none());

        let revealed = layout.reveal(7, offset);
        assert_eq!(revealed, 42.);
        assert_eq!(layout.scroll_window(8, 999.), (1, revealed));
        assert_eq!(frame.scrollbar.limit, revealed);

        let offset = 27.02;
        let frame = layout.prepare(first, 8, 8, offset, []);
        let seam = frame.rows[1].activation.y;
        let before = f32::from_bits(seam.to_bits() - 1);
        for (y, expected) in [(before, 1), (seam, 2)] {
            assert_eq!(frame.pointed_row(12., y).unwrap().index, expected);
            assert_eq!(layout.row_at(first, offset, 12., y), Some(expected));
        }
    }
}
