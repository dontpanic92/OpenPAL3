use super::{ListChrome, Rect, Sprite};
use radiance::ui::{UiRect, UiSurface, surface::draw_visual};

#[derive(Clone, Copy)]
pub(in crate::openpal4) struct ListPainter<'a> {
    surface: &'a dyn UiSurface,
    origin: [f32; 2],
    scale: f32,
}

impl<'a> ListPainter<'a> {
    pub fn new(surface: &'a dyn UiSurface, origin: [f32; 2], scale: f32) -> Self {
        Self {
            surface,
            origin,
            scale,
        }
    }

    fn rect(self, r: Rect) -> UiRect {
        UiRect::new(
            self.origin[0] + r.x * self.scale,
            self.origin[1] + r.y * self.scale,
            r.w * self.scale,
            r.h * self.scale,
        )
    }

    pub fn sprite(self, sprite: &Sprite, bounds: Rect) {
        draw_visual(self.surface, &sprite.to_ui_visual(), self.rect(bounds));
    }

    pub fn texture(self, id: i32, bounds: Rect) {
        self.surface.draw_texture(id, self.rect(bounds));
    }

    pub fn clipped(self, bounds: Rect, mut draw: impl FnMut(Self)) {
        if bounds.w > 0. && bounds.h > 0. {
            self.surface
                .clip_rect(self.rect(bounds), &mut || draw(self));
        }
    }

    fn label(self, x: f32, y: f32, gray: f32, text: &str) {
        self.surface.draw_font_line(
            1,
            [
                self.origin[0] + x * self.scale,
                self.origin[1] + y * self.scale,
            ],
            13. * self.scale,
            [gray, gray, gray, 1.],
            text,
        );
    }

    pub fn clipped_label(self, bounds: Rect, text: &str) {
        self.clipped(bounds, |painter| {
            painter.label(bounds.x, bounds.y, 0., text)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn clipped_rows_keep_native_brush_order_and_icon_spacing() {
        let (recording, ui) = RecordingUiHost::create();
        let sprite = |texture| Sprite::from_parts(texture, [0., 0., 1., 1.]);
        let chrome = ListChrome {
            selection: sprite(1),
            hover: sprite(2),
            row_sep: sprite(3),
            ..ListChrome::default()
        };
        let painter = ListPainter::new(&ui, [100., 50.], 2.);
        let paint = |selection_uses_hover, leading_icon| {
            recording.calls.borrow_mut().clear();
            NativeList {
                body: Rect {
                    x: 10.,
                    y: 20.,
                    w: 60.,
                    h: 40.,
                },
                style: NativeListStyle {
                    brush_top: 1.,
                    brush_height: 22.,
                    separator_top: 22.,
                    text_top: 6.,
                    selection_uses_hover,
                },
                rows: vec![NativeListRow {
                    top: 16.,
                    selected: true,
                    hovered: true,
                    label: "Row".to_owned(),
                    leading_icon,
                    gray: 0.,
                    extra_cells: Vec::new(),
                }],
            }
            .paint(painter, &chrome);
            assert!(matches!(
                recording.calls.borrow().first(),
                Some(UiCall::ClipRect {
                    x0: 120.,
                    y0: 90.,
                    x1: 240.,
                    y1: 170.,
                })
            ));
        };
        let images = || {
            recording
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect { texture_com_id, .. } => Some(*texture_com_id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let text_position = || {
            recording.calls.borrow().iter().find_map(|call| match call {
                UiCall::TextAt { x, y, s, .. } if s == "Row" => Some([*x, *y]),
                _ => None,
            })
        };
        paint(false, None);
        assert_eq!(images(), [1, 2, 3]);
        assert_eq!(text_position(), Some([134., 94.]));
        paint(true, Some(sprite(4)));
        assert_eq!(images(), [2, 3, 4]);
        assert_eq!(text_position(), Some([160., 94.]));
    }
}

#[derive(Clone, Copy)]
pub(in crate::openpal4) struct NativeListStyle {
    pub brush_top: f32,
    pub brush_height: f32,
    pub separator_top: f32,
    pub text_top: f32,
    pub selection_uses_hover: bool,
}

pub(in crate::openpal4) struct NativeListRow {
    pub top: f32,
    pub selected: bool,
    pub hovered: bool,
    pub label: String,
    pub leading_icon: Option<Sprite>,
    pub gray: f32,
    pub extra_cells: Vec<(f32, String)>,
}

pub(in crate::openpal4) struct NativeList {
    pub body: Rect,
    pub style: NativeListStyle,
    pub rows: Vec<NativeListRow>,
}

impl NativeList {
    pub fn paint(self, painter: ListPainter<'_>, chrome: &ListChrome) {
        painter.clipped(self.body, |painter| {
            self.paint_rows(painter, chrome);
        });
    }

    fn paint_rows(&self, painter: ListPainter<'_>, chrome: &ListChrome) {
        let Self { body, style, rows } = self;
        for row in rows {
            let brush = Rect {
                x: body.x,
                y: row.top + style.brush_top,
                w: body.w,
                h: style.brush_height,
            };
            chrome.paint_brushes(
                painter,
                brush,
                row.selected,
                row.hovered,
                style.selection_uses_hover,
            );
            chrome.paint_separator(painter, *body, row.top + style.separator_top);
            let text_x = if let Some(icon) = &row.leading_icon {
                painter.sprite(
                    icon,
                    Rect {
                        x: body.x + 4.,
                        y: row.top + 4.,
                        w: 14.,
                        h: 14.,
                    },
                );
                body.x + 20.
            } else {
                body.x + 7.
            };
            let y = row.top + style.text_top;
            painter.label(text_x, y, row.gray, &row.label);
            for (x, text) in &row.extra_cells {
                painter.label(*x, y, row.gray, text);
            }
        }
    }
}

impl ListChrome {
    pub(in crate::openpal4) fn paint_brushes(
        &self,
        painter: ListPainter<'_>,
        rect: Rect,
        selected: bool,
        hovered: bool,
        selection_uses_hover: bool,
    ) {
        if selected && !selection_uses_hover {
            painter.sprite(&self.selection, rect);
        }
        if hovered || (selected && selection_uses_hover) {
            painter.sprite(&self.hover, rect);
        }
    }

    pub(in crate::openpal4) fn paint_separator(
        &self,
        painter: ListPainter<'_>,
        bounds: Rect,
        y: f32,
    ) {
        painter.sprite(&self.row_sep, Rect { y, h: 4., ..bounds });
    }
}

pub(in crate::openpal4) struct NativeTable<const N: usize> {
    pub columns: [f32; N],
}

impl<const N: usize> NativeTable<N> {
    pub fn paint_header(
        &self,
        painter: ListPainter<'_>,
        chrome: &ListChrome,
        bounds: Rect,
        separator: Rect,
        captions: [(&Sprite, f32); N],
        clipped: bool,
    ) {
        if bounds.w <= 0. {
            return;
        }
        let columns = self.columns;
        let paint = |painter: ListPainter<'_>| {
            let mut x = bounds.x;
            for (width, (label, caption_width)) in columns.into_iter().zip(captions) {
                if width <= 0. {
                    continue;
                }
                painter.sprite(
                    &chrome.col_sep,
                    Rect {
                        x: x + width - 2.,
                        w: 2.,
                        ..bounds
                    },
                );
                painter.sprite(
                    label,
                    Rect {
                        x: x + (width - caption_width - 5.) * 0.5,
                        y: bounds.y + 2.5,
                        w: caption_width,
                        h: 17.,
                    },
                );
                x += width;
            }
        };
        if clipped {
            painter.clipped(bounds, paint);
        } else {
            paint(painter);
        }
        painter.sprite(&chrome.row_sep, separator);
    }

    pub fn paint_list(&self, painter: ListPainter<'_>, chrome: &ListChrome, list: NativeList) {
        let body = list.body;
        self.paint_body(painter, chrome, body, move |painter, chrome| {
            list.paint_rows(painter, chrome);
        });
    }

    pub fn paint_body(
        &self,
        painter: ListPainter<'_>,
        chrome: &ListChrome,
        body: Rect,
        mut paint: impl FnMut(ListPainter<'_>, &ListChrome),
    ) {
        let columns = self.columns;
        painter.clipped(body, |painter| {
            let mut edge = body.x;
            for width in columns {
                if width <= 0. {
                    continue;
                }
                edge += width;
                painter.sprite(
                    &chrome.col_sep,
                    Rect {
                        x: edge - 2.,
                        w: 2.,
                        ..body
                    },
                );
            }
            paint(painter, chrome);
        });
    }
}
