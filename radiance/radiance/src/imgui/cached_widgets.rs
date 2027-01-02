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

    fn measure(&self, text: &str, wrap_width: f32) -> Option<[f32; 2]> {
        self.context
            .measure_cached_text(
                self.ui.current_font().id(),
                self.ui.current_font_size(),
                wrap_width,
                text,
            )
            .map(|[width, height]| [width.ceil(), height])
    }

    fn paint(
        &self,
        pos: [f32; 2],
        mut color: [f32; 4],
        text: &str,
        wrap_width: f32,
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
            wrap_width,
            color,
            text,
        ) {
            unsafe {
                sys::ImDrawList_AddText_FontPtr(
                    sys::igGetWindowDrawList(),
                    sys::igGetFont(),
                    self.ui.current_font_size(),
                    pos.into(),
                    imgui::ImColor32::from(color).to_bits(),
                    text.as_ptr().cast(),
                    text.as_ptr().add(text.len()).cast(),
                    wrap_width,
                    std::ptr::null(),
                );
            }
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
        if text.is_ascii() {
            self.ui.text_colored(color, text);
            return;
        }
        let (pos, wrap_width) = unsafe {
            let window = &*sys::igGetCurrentWindowRead();
            if window.SkipItems {
                return;
            }
            let dc = &window.DC;
            let wrap_width = if dc.TextWrapPos >= 0. {
                sys::igCalcWrapWidthForPos(dc.CursorPos, dc.TextWrapPos)
            } else {
                0.
            };
            (
                [dc.CursorPos.x, dc.CursorPos.y + dc.CurrLineTextBaseOffset],
                wrap_width,
            )
        };
        let Some(size) = self.measure(text, wrap_width) else {
            self.ui.text_colored(color, text);
            return;
        };
        let visible = unsafe {
            sys::igItemSize_Vec2(size.into(), 0.);
            sys::igItemAdd(
                sys::ImRect {
                    Min: pos.into(),
                    Max: [pos[0] + size[0], pos[1] + size[1]].into(),
                },
                0,
                std::ptr::null(),
                0,
            )
        };
        if visible {
            self.paint(pos, color, text, wrap_width, None);
        }
    }

    pub fn button(&self, id: &str, label: &str) -> bool {
        self.button_with_size(&format!("{}###{id}", visible_label(label)), [0.; 2])
    }

    /// Preserve the native label's `##` / `###` identity and ImGui size semantics.
    pub fn button_with_size(&self, label: &str, mut size: [f32; 2]) -> bool {
        let text = visible_label(label);
        if text.is_ascii() {
            return self.ui.button_with_size(label, size);
        }
        let Some(text_size) = self.measure(text, 0.) else {
            return self.ui.button_with_size(label, size);
        };
        let style = self.ui.clone_style();
        for (axis, side) in size.iter_mut().enumerate() {
            if *side == 0. {
                *side = text_size[axis] + 2. * style.frame_padding[axis];
            }
        }
        let pressed = {
            // Pass the original label for native ID hashing and navigation.
            let _hidden = self.ui.push_style_color(StyleColor::Text, [0.; 4]);
            self.ui.button_with_size(label, size)
        };
        if self.ui.is_item_visible() {
            let min = self.ui.item_rect_min();
            let max = self.ui.item_rect_max();
            let pos = std::array::from_fn(|i| {
                let pad = style.frame_padding[i];
                min[i]
                    + pad
                    + (max[i] - min[i] - 2. * pad - text_size[i]).max(0.)
                        * style.button_text_align[i]
            });
            self.paint(
                pos,
                style.colors[StyleColor::Text as usize],
                text,
                0.,
                Some((min, max)),
            );
        }
        pressed
    }

    pub fn selectable(&self, id: &str, label: &str, selected: bool) -> bool {
        let label = visible_label(label);
        let Some([width, height]) = self.measure(label, 0.) else {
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
                0.,
                Some((pos, [pos[0] + width, pos[1] + height])),
            );
        }
        pressed
    }

    /// Run the popup body, if open, before painting the preview on the parent window.
    pub fn combo<R>(&self, id: &str, preview: &str, body: impl FnOnce() -> R) -> Option<R> {
        let preview = visible_label(preview);
        let cached = self.measure(preview, 0.).is_some();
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
                    0.,
                    Some((min, [right, bottom])),
                );
            }
        }
        result
    }

    /// Measure text for custom drawing in the current window, in display coordinates.
    pub fn text_size(&self, text: &str) -> [f32; 2] {
        self.measure(text, 0.)
            .unwrap_or_else(|| self.ui.calc_text_size(text))
    }

    /// Paint on the current window without advancing its layout cursor.
    pub fn text_at(&self, pos: [f32; 2], color: [f32; 4], text: &str) {
        self.paint(pos, color, text, 0., None);
    }
}

fn visible_label(label: &str) -> &str {
    label.split_once("##").map_or(label, |(text, _)| text)
}
