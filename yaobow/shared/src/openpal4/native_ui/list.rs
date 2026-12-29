use std::ops::Range;

use radiance::ui::{UiBoundList, UiEvent, UiPointer, UiRect, UiTree, UiTreeFrame};

use super::{
    ListChrome, MenuFrameContext, MenuListGeometry, MenuListState, NativePainter, Rect, Sprite,
    hit_button,
};

/// Binds clipped rows in the caller's tree and presents that same range.
/// The screen still owns selection timing, scrollbar art, and semantic actions.
pub(in crate::openpal4) struct InteractiveList {
    pub geometry: MenuListGeometry,
    first_control: u32,
    bindings: UiBoundList,
}

pub(in crate::openpal4) struct BoundRows {
    visible: Range<usize>,
    scroll: f32,
    selected: usize,
}

impl InteractiveList {
    pub fn install(tree: &mut UiTree, geometry: MenuListGeometry, first: u32, name: &str) -> Self {
        let controls = first..first + geometry.slots();
        for id in controls.clone() {
            tree.push_root(hit_button(
                id,
                &format!("{name}{}", id - first),
                Rect::default(),
            ));
        }
        Self {
            geometry,
            first_control: first,
            bindings: UiBoundList::new(controls),
        }
    }

    pub fn bind(
        &self,
        tree: &mut UiTree,
        state: &MenuListState,
        count: usize,
        identity: impl Fn(usize) -> u64,
    ) -> BoundRows {
        let visible = self.geometry.visible(state.scroll, count);
        let selected = state.selected as usize;
        self.bindings
            .bind_range(tree, visible.clone(), |tree, row| {
                let node = tree
                    .node_mut(row.control)
                    .expect("installed interactive list row");
                node.rect = row.item.map_or_else(UiRect::default, |item| {
                    self.geometry.clipped(item, state.scroll)
                });
                node.visible = node.rect.width > 0. && node.rect.height > 0.;
                node.set_selected(row.item == Some(selected));
                row.item.filter(|_| node.visible).map(&identity)
            });
        BoundRows {
            visible,
            scroll: state.scroll,
            selected,
        }
    }

    pub fn resolve_tree(
        tree: &mut UiTree,
        frame: MenuFrameContext<'_>,
    ) -> (UiTreeFrame, Vec<UiEvent>) {
        tree.update_frame(
            frame.ui,
            frame.origin,
            [frame.scale; 2],
            UiPointer {
                wheel: 0.,
                ..frame.screen_pointer()
            },
            None,
        )
    }

    pub fn clicked(&self, tree: &UiTree, rows: &BoundRows, control: u32) -> Option<i32> {
        self.bindings.binding(tree, control)?;
        let index = rows.visible.start + (control - self.first_control) as usize;
        rows.visible.contains(&index).then_some(index as i32)
    }

    pub fn prepare(
        &self,
        tree: &UiTree,
        frame: Option<&UiTreeFrame>,
        rows: BoundRows,
        style: NativeListStyle,
        content: impl Fn(usize) -> (String, Option<Sprite>),
    ) -> NativeList {
        let first = rows.visible.start;
        NativeList {
            body: self.geometry.body,
            style,
            rows: rows
                .visible
                .map(|index| {
                    let id = self.first_control + (index - first) as u32;
                    let hovered = frame.is_some_and(|frame| {
                        tree.node(id).is_some_and(|node| {
                            node.visible && frame.root_control_state(node).hovered
                        })
                    });
                    let (label, leading_icon) = content(index);
                    NativeListRow {
                        top: self.geometry.top(index, rows.scroll),
                        selected: index == rows.selected,
                        hovered,
                        label,
                        leading_icon,
                        gray: 0.,
                        extra_cells: Vec::new(),
                    }
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};

    #[test]
    fn interactive_rows_share_partial_bounds_binding_and_presentation() {
        let (_, ui) = RecordingUiHost::create();
        let body = Rect {
            x: 10.,
            y: 20.,
            w: 60.,
            h: 40.,
        };
        let geometry = MenuListGeometry::with_body(body, body, 24., 24.);
        let mut tree = UiTree::from_roots(Vec::new());
        let list = InteractiveList::install(&mut tree, geometry, 10, "Row");
        let mut state = MenuListState {
            selected: 1,
            scroll: 30.,
        };
        let bind = |tree: &mut UiTree, state: &MenuListState| {
            list.bind(tree, state, 6, |i| 100 + i as u64)
        };
        let rows = bind(&mut tree, &state);
        let frame = |pointer| MenuFrameContext {
            ui: &ui,
            origin: [80., 40.],
            scale: 2.,
            pointer,
            clock: 0.,
        };
        let point = [25., 21.];
        let (resolved, _) =
            InteractiveList::resolve_tree(&mut tree, frame(UiPointer::new(point, true, true)));
        let bounds = |id| tree.node(id).unwrap().rect;
        assert_eq!(bounds(10), UiRect::new(10., 20., 60., 18.));
        assert_eq!(bounds(11), UiRect::new(10., 38., 60., 22.));
        assert_eq!(list.clicked(&tree, &rows, 10), Some(1));
        let style = NativeListStyle {
            brush_top: 1.,
            brush_height: 22.,
            separator_top: 22.,
            text_top: 6.,
            selection_uses_hover: true,
        };
        let presentation = list.prepare(&tree, Some(&resolved), rows, style, |i| {
            (i.to_string(), None)
        });
        assert_eq!(
            presentation
                .rows
                .iter()
                .map(|r| (r.top, r.label.as_str(), r.selected, r.hovered))
                .collect::<Vec<_>>(),
            [(14., "1", true, true), (38., "2", false, false)]
        );

        state.scroll += 24.;
        bind(&mut tree, &state);
        assert_eq!(tree.node(10).unwrap().binding_key, Some(102));
        let (_, events) = InteractiveList::resolve_tree(
            &mut tree,
            frame(UiPointer {
                released: true,
                ..UiPointer::new(point, false, false)
            }),
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, UiEvent::Clicked { .. }))
        );
    }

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
        let painter = NativePainter::new(&ui, [100., 50.], 2.);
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
    pub fn paint(self, painter: NativePainter<'_>, chrome: &ListChrome) {
        painter.clipped(self.body, |painter| {
            self.paint_rows(painter, chrome);
        });
    }

    fn paint_rows(&self, painter: NativePainter<'_>, chrome: &ListChrome) {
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
            painter.list_label(text_x, y, row.gray, &row.label);
            for (x, text) in &row.extra_cells {
                painter.list_label(*x, y, row.gray, text);
            }
        }
    }
}

impl ListChrome {
    pub(in crate::openpal4) fn paint_brushes(
        &self,
        painter: NativePainter<'_>,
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
        painter: NativePainter<'_>,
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
        painter: NativePainter<'_>,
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
        let paint = |painter: NativePainter<'_>| {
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

    pub fn paint_list(&self, painter: NativePainter<'_>, chrome: &ListChrome, list: NativeList) {
        let body = list.body;
        self.paint_body(painter, chrome, body, move |painter, chrome| {
            list.paint_rows(painter, chrome);
        });
    }

    pub fn paint_body(
        &self,
        painter: NativePainter<'_>,
        chrome: &ListChrome,
        body: Rect,
        mut paint: impl FnMut(NativePainter<'_>, &ListChrome),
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
