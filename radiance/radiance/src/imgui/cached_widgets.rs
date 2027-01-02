use imgui::{ProgressBar, StyleColor, Ui, sys};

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

    pub fn text_wrapped(&self, text: impl AsRef<str>) {
        let unwrapped = unsafe { (*sys::igGetCurrentWindowRead()).DC.TextWrapPos < 0. };
        let _wrap = unwrapped.then(|| self.ui.push_text_wrap_pos());
        self.text(text);
    }

    pub fn text_colored(&self, color: [f32; 4], text: impl AsRef<str>) {
        let text = text.as_ref();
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
        self.selectable_with_size(
            &format!("{}###{id}", visible_label(label)),
            selected,
            [0.; 2],
        )
    }

    pub fn checkbox(&self, label: &str, value: &mut bool) -> bool {
        let text = visible_label(label);
        let Some([width, height]) = self.measure(text, 0.).filter(|_| !text.is_empty()) else {
            return self.ui.checkbox(label, value);
        };
        let style = self.ui.clone_style();
        let side = self.ui.frame_height();
        let gap = style.item_inner_spacing[0];
        let pressed = {
            // Use a single native hit target and preserve the original label ID.
            let _transparent = [
                StyleColor::Text,
                StyleColor::Button,
                StyleColor::ButtonHovered,
                StyleColor::ButtonActive,
                StyleColor::Border,
                StyleColor::BorderShadow,
            ]
            .map(|color| self.ui.push_style_color(color, [0.; 4]));
            self.ui.button_with_size(
                label,
                [
                    side + gap + width,
                    (height + 2. * style.frame_padding[1]).max(side),
                ],
            )
        };
        if pressed {
            *value = !*value;
        }
        if self.ui.is_item_visible() {
            let [x, y] = self.ui.item_rect_min();
            let color = |kind| {
                let mut color = self.ui.style_color(kind);
                color[3] *= style.alpha;
                color
            };
            let frame = match (self.ui.is_item_hovered(), self.ui.is_item_active()) {
                (true, true) => StyleColor::FrameBgActive,
                (true, false) => StyleColor::FrameBgHovered,
                _ => StyleColor::FrameBg,
            };
            {
                let list = self.ui.get_window_draw_list();
                let max = [x + side, y + side];
                list.add_rect([x, y], max, color(frame))
                    .rounding(style.frame_rounding)
                    .filled(true)
                    .build();
                if style.frame_border_size > 0. {
                    list.add_rect([x, y], max, color(StyleColor::Border))
                        .rounding(style.frame_rounding)
                        .thickness(style.frame_border_size)
                        .build();
                }
                if *value {
                    let point = |dx, dy| [x + side * dx, y + side * dy];
                    let color = color(StyleColor::CheckMark);
                    let mid = point(0.42, 0.68);
                    for (from, to) in [(point(0.26, 0.51), mid), (mid, point(0.75, 0.34))] {
                        list.add_line(from, to, color)
                            .thickness((side / 10.).max(1.))
                            .build();
                    }
                }
            }
            self.paint(
                [x + side + gap, y + style.frame_padding[1]],
                self.ui.style_color(StyleColor::Text),
                text,
                0.,
                None,
            );
        }
        pressed
    }

    pub fn selectable_with_size(&self, label: &str, selected: bool, mut size: [f32; 2]) -> bool {
        let text = visible_label(label);
        let Some(text_size) = self.measure(text, 0.) else {
            return self
                .ui
                .selectable_config(label)
                .selected(selected)
                .size(size)
                .build();
        };
        if size[0] == 0. {
            size[0] = text_size[0].max(self.ui.content_region_avail()[0]);
        }
        if size[1] == 0. {
            size[1] = text_size[1];
        }
        let pos = unsafe {
            let dc = &(*sys::igGetCurrentWindowRead()).DC;
            [dc.CursorPos.x, dc.CursorPos.y + dc.CurrLineTextBaseOffset]
        };
        let pressed = {
            let _hidden = self.ui.push_style_color(StyleColor::Text, [0.; 4]);
            self.ui
                .selectable_config(label)
                .selected(selected)
                .size(size)
                .build()
        };
        if self.ui.is_item_visible() {
            self.paint(
                pos,
                self.ui.style_color(StyleColor::Text),
                text,
                0.,
                Some((pos, self.ui.item_rect_max())),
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

    pub fn progress_bar(&self, fraction: f32, size: [f32; 2], overlay: Option<&str>) {
        let Some((text, [width, height])) =
            overlay.and_then(|text| self.measure(text, 0.).map(|bounds| (text, bounds)))
        else {
            let bar = ProgressBar::new(fraction).size(size);
            match overlay {
                Some(text) => bar.overlay_text(text).build(self.ui),
                None => bar.build(self.ui),
            }
            return;
        };
        ProgressBar::new(fraction)
            .size(size)
            .overlay_text("")
            .build(self.ui);
        if width <= 0. || !self.ui.is_item_visible() {
            return;
        }
        let style = self.ui.clone_style();
        let min = self.ui.item_rect_min().map(|v| v + style.frame_border_size);
        let max = self.ui.item_rect_max().map(|v| v - style.frame_border_size);
        let fill_right = min[0] + (max[0] - min[0]) * fraction.clamp(0., 1.);
        let x = (fill_right + style.item_spacing[0])
            .min(max[0] - width - style.item_inner_spacing[0])
            .max(min[0]);
        let y = min[1] + ((max[1] - min[1] - height) * 0.5).max(0.);
        self.paint(
            [x, y],
            self.ui.style_color(StyleColor::Text),
            text,
            0.,
            Some((min, max)),
        );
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
