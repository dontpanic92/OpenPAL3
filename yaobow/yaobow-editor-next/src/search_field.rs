use std::ops::Range;

use gpui::{
    Bounds, ClipboardItem, ClipboardKind, Context, ElementInputHandler, EntityInputHandler,
    FocusHandle, KeyDownEvent, Pixels, Point, ShapedLine, TextAlign, TextRun, UTF16Selection,
    Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use unicode_segmentation::UnicodeSegmentation;

pub struct SearchField {
    focus: FocusHandle,
    text: String,
    selection: Range<usize>,
    marked: Option<Range<usize>>,
    layout: Option<(Bounds<Pixels>, ShapedLine)>,
}

impl SearchField {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: String::new(),
            selection: 0..0,
            marked: None,
            layout: None,
        }
    }

    pub fn query(&self) -> &str {
        &self.text
    }

    fn to_utf16(&self, range: Range<usize>) -> Range<usize> {
        let offset = |index| self.text[..index].encode_utf16().count();
        offset(range.start)..offset(range.end)
    }

    fn from_utf16(&self, range: Range<usize>) -> Range<usize> {
        let offset = |index| {
            let mut units = 0;
            for (byte, ch) in self.text.char_indices() {
                if units + ch.len_utf16() > index {
                    return byte;
                }
                units += ch.len_utf16();
            }
            self.text.len()
        };
        offset(range.start)..offset(range.end.max(range.start))
    }

    fn replace(&mut self, range: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range
            .map(|range| self.from_utf16(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        let text = text.replace(['\r', '\n'], " ");
        self.text.replace_range(range.clone(), &text);
        self.layout = None;
        let end = range.start + text.len();
        self.selection = end..end;
        self.marked = None;
        range.start..end
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if self.marked.is_some() {
            return;
        }
        if stroke.modifiers.platform || stroke.modifiers.control {
            match stroke.key.as_str() {
                "a" => self.selection = 0..self.text.len(),
                "v" => {
                    if let Some(text) = cx
                        .read_clipboard(ClipboardKind::Standard)
                        .and_then(|item| item.text())
                    {
                        self.replace(None, &text);
                    }
                }
                "c" | "x" if !self.selection.is_empty() => {
                    cx.write_clipboard(
                        ClipboardKind::Standard,
                        ClipboardItem::new_string(self.text[self.selection.clone()].to_owned()),
                    );
                    if stroke.key == "x" {
                        self.replace(None, "");
                    }
                }
                _ => return,
            }
        } else {
            let start = self.selection.start;
            let end = self.selection.end;
            let prev = self
                .text
                .grapheme_indices(true)
                .rev()
                .find(|(index, _)| *index < start)
                .map_or(0, |(index, _)| index);
            let next = self
                .text
                .grapheme_indices(true)
                .find(|(index, _)| *index > end)
                .map_or(self.text.len(), |(index, _)| index);
            let caret = |i| i..i;
            match stroke.key.as_str() {
                "left" => self.selection = caret(if start == end { prev } else { start }),
                "right" => self.selection = caret(if start == end { next } else { end }),
                "home" => self.selection = caret(0),
                "end" => self.selection = caret(self.text.len()),
                "backspace" | "delete" => {
                    if start == end {
                        self.selection = if stroke.key == "backspace" {
                            prev..end
                        } else {
                            start..next
                        };
                    }
                    self.replace(None, "");
                }
                _ => return,
            }
        }
        window.notify_text_input_changed(&self.focus);
        cx.stop_propagation();
        cx.notify();
    }
}

impl EntityInputHandler for SearchField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.from_utf16(range);
        *adjusted = Some(self.to_utf16(range.clone()));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16(self.selection.clone()),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection = self.from_utf16(range);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(range, text);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = self.replace(range, text);
        if let Some(selected) = selected {
            let units = self.to_utf16(inserted.clone());
            self.selection = self.from_utf16(
                units.start + selected.start.min(units.len())
                    ..units.start + selected.end.min(units.len()),
            );
        }
        self.marked = (!inserted.is_empty()).then_some(inserted);
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let Some((painted, line)) = &self.layout else {
            return Some(bounds);
        };
        let range = self.from_utf16(range);
        let x = line.x_for_index(range.start);
        Some(Bounds::new(
            point(painted.left() + x, painted.top()),
            size(
                (line.x_for_index(range.end) - x).abs().max(px(1.)),
                painted.size.height,
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let (bounds, line) = self.layout.as_ref()?;
        let offset = if self.text.is_empty() {
            0
        } else {
            line.closest_index_for_x(point.x - bounds.left())
        };
        Some(self.text[..offset].encode_utf16().count())
    }
}

impl Render for SearchField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focus = self.focus.clone();
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if let Some(index) = this.character_index_for_point(event.position, window, cx)
                    {
                        this.set_selected_text_range(index..index, window, cx);
                    }
                }),
            )
            .flex_1()
            .min_w_0()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(rgb(0x18212c))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let input = entity.read(cx);
                        let style = window.text_style();
                        let display = if input.text.is_empty() {
                            "Search assets..."
                        } else {
                            &input.text
                        };
                        let run = TextRun {
                            len: display.len(),
                            font: style.font(),
                            color: if input.text.is_empty() {
                                rgb(0x93a4b8).into()
                            } else {
                                style.color
                            },
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(
                            display.to_owned().into(),
                            style.font_size.to_pixels(window.rem_size()),
                            &[run],
                            None,
                        );
                        let start = line.x_for_index(input.selection.start);
                        let end = line.x_for_index(input.selection.end);
                        let origin = point(
                            bounds.left() - (end - bounds.size.width + px(4.)).max(px(0.)),
                            bounds.top(),
                        );
                        let painted = Bounds::new(origin, bounds.size);
                        if focus.is_focused(window) {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity.clone()),
                                cx,
                            );
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(origin.x + start.min(end), origin.y),
                                    size((end - start).abs().max(px(1.)), bounds.size.height),
                                ),
                                rgb(0x527bae),
                            ));
                        }
                        let result = line.paint(
                            origin,
                            bounds.size.height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        if let Err(error) = result {
                            log::error!("paint asset search: {error:#}");
                        }
                        entity.update(cx, |input, _| input.layout = Some((painted, line)));
                    },
                )
                .h(px(24.))
                .w_full(),
            )
    }
}
