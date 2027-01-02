use imgui::{StyleColor, Ui, sys};

use super::{ImguiContext, PositionedDrawLayer};

/// Native ImGui controls whose labels can use the positioned glyph cache.
/// Call inside an ImGui window with the desired font already pushed.
pub struct CachedWidgets<'a> {
    context: &'a ImguiContext,
    ui: &'a Ui,
}

impl<'a> CachedWidgets<'a> {
    pub fn new(context: &'a ImguiContext, ui: &'a Ui) -> Self {
        Self { context, ui }
    }

    fn measure(&self, text: &str) -> Option<[f32; 2]> {
        self.context
            .measure_cached_text(
                self.ui.current_font().id(),
                self.ui.current_font_size(),
                0.,
                text,
            )
            .map(|[width, height]| [width.ceil(), height])
    }

    fn paint(
        &self,
        pos: [f32; 2],
        mut color: [f32; 4],
        text: &str,
        clip: Option<([f32; 2], [f32; 2])>,
    ) {
        color[3] *= self.ui.clone_style().alpha;
        if let Some((min, max)) = clip {
            // Do not keep a DrawListMut guard alive while the cache acquires it.
            unsafe { sys::igPushClipRect(min.into(), max.into(), true) };
        }
        if !self.context.draw_cached_text(
            self.ui,
            PositionedDrawLayer::Window,
            pos,
            self.ui.current_font_size(),
            0.,
            color,
            text,
        ) {
            self.ui.get_window_draw_list().add_text(pos, color, text);
        }
        if clip.is_some() {
            unsafe { sys::igPopClipRect() };
        }
    }

    pub fn text(&self, text: impl AsRef<str>) {
        self.text_colored(self.ui.style_color(StyleColor::Text), text);
    }

    pub fn text_colored(&self, color: [f32; 4], text: impl AsRef<str>) {
        let text = text.as_ref();
        let Some(size) = self.measure(text) else {
            self.ui.text_colored(color, text);
            return;
        };
        let pos = self.ui.cursor_screen_pos();
        self.ui.dummy(size);
        if self.ui.is_item_visible() {
            self.paint(pos, color, text, None);
        }
    }

    pub fn button(&self, id: &str, label: &str) -> bool {
        let label = visible_label(label);
        let Some([width, height]) = self.measure(label) else {
            return self.ui.button(format!("{label}###{id}"));
        };
        let style = self.ui.clone_style();
        let [pad_x, pad_y] = style.frame_padding;
        let pressed = self.ui.button_with_size(
            format!("###{id}"),
            [width + 2. * pad_x, height + 2. * pad_y],
        );
        if self.ui.is_item_visible() {
            let [x0, y0] = self.ui.item_rect_min();
            let [x1, y1] = self.ui.item_rect_max();
            self.paint(
                [x0 + pad_x, y0 + pad_y],
                style.colors[StyleColor::Text as usize],
                label,
                Some(([x0, y0], [x1, y1])),
            );
        }
        pressed
    }

    pub fn selectable(&self, id: &str, label: &str, selected: bool) -> bool {
        let label = visible_label(label);
        let Some([width, height]) = self.measure(label) else {
            return self
                .ui
                .selectable_config(format!("{label}###{id}"))
                .selected(selected)
                .build();
        };
        let pos = self.ui.cursor_screen_pos();
        let width = width.max(self.ui.content_region_avail()[0]);
        let pressed = self
            .ui
            .selectable_config(format!("###{id}"))
            .selected(selected)
            .size([width, height])
            .build();
        if self.ui.is_item_visible() {
            self.paint(
                pos,
                self.ui.style_color(StyleColor::Text),
                label,
                Some((pos, [pos[0] + width, pos[1] + height])),
            );
        }
        pressed
    }

    /// Run the popup body, if open, before painting the preview on the parent window.
    pub fn combo<R>(&self, id: &str, preview: &str, body: impl FnOnce() -> R) -> Option<R> {
        let preview = visible_label(preview);
        let cached = self.measure(preview).is_some();
        let result = self
            .ui
            .begin_combo(format!("###{id}"), if cached { "" } else { preview })
            .map(|_popup| body());
        if cached && self.ui.is_item_visible() {
            let min = self.ui.item_rect_min();
            let [right, bottom] = self.ui.item_rect_max();
            let [pad_x, pad_y] = self.ui.clone_style().frame_padding;
            let right = right - self.ui.frame_height();
            if right > min[0] + pad_x {
                self.paint(
                    [min[0] + pad_x, min[1] + pad_y],
                    self.ui.style_color(StyleColor::Text),
                    preview,
                    Some((min, [right, bottom])),
                );
            }
        }
        result
    }

    /// Measure text for custom drawing in the current window, in display coordinates.
    pub fn text_size(&self, text: &str) -> [f32; 2] {
        self.measure(text)
            .unwrap_or_else(|| self.ui.calc_text_size(text))
    }

    /// Paint on the current window without advancing its layout cursor.
    pub fn text_at(&self, pos: [f32; 2], color: [f32; 4], text: &str) {
        self.paint(pos, color, text, None);
    }
}

fn visible_label(label: &str) -> &str {
    label.split_once("##").map_or(label, |(text, _)| text)
}
