use std::ffi::CString;

use crosscom::{ComRc, IAction};
use radiance::comdef::IUiHostImpl;
use radiance::imgui::CachedWidgets;

use super::ImguiUiHost;
use super::frame::{
    ImguiFrameState, menu_popup_extra_width, scale_script_dimension, submit_image_batch,
    widen_next_menu_popup, with_frame,
};
use super::text::{
    RichTextRun, TEXT_BUFFER_CAP, TextBuffer, compute_line_ranges, native_text_font,
    native_text_lines, render_clipped_lines,
};

impl ImguiUiHost {
    fn layout_native_sc(
        &self,
        frame: &ImguiFrameState<'_>,
        font_idx: i32,
        size: f32,
        width: f32,
        color: [f32; 4],
        text: &str,
    ) -> (f32, Vec<Vec<RichTextRun>>) {
        let (font, draw_size, line_height) = native_text_font(frame.ui, font_idx, size);
        let _font = frame.ui.push_font(font);
        let lines = self
            .rich_text_formatter
            .layout_runs(text, width, color, &|ch| {
                let mut buffer = [0; 4];
                positioned_text_advance(frame, draw_size, ch.encode_utf8(&mut buffer))
            });
        (line_height, lines)
    }
}

fn measure_positioned_text(
    frame: &ImguiFrameState<'_>,
    size: f32,
    wrap: f32,
    text: &str,
) -> Option<[f32; 2]> {
    let dpi = if frame.dpi_scale.is_finite() && frame.dpi_scale > 0. {
        frame.dpi_scale
    } else {
        1.
    };
    frame
        .imgui_context
        .as_ref()?
        .measure_cached_text(frame.ui.current_font().id(), size * dpi, wrap * dpi, text)
        .map(|bounds| bounds.map(|n| n / dpi))
}

fn positioned_text_advance(frame: &ImguiFrameState<'_>, size: f32, text: &str) -> f32 {
    measure_positioned_text(frame, size, 0., text).map_or_else(
        || frame.ui.calc_text_size(text)[0] * size / frame.ui.current_font_size(),
        |bounds| bounds[0],
    )
}

fn flow_text(frame: &ImguiFrameState<'_>, text: &str) {
    if let Some(context) = &frame.imgui_context {
        CachedWidgets::new(context, frame.ui).text(text);
    } else {
        frame.ui.text(text);
    }
}

fn flow_button(frame: &ImguiFrameState<'_>, label: &str, w: f32, h: f32) -> bool {
    let size = frame.scaled_size(w, h);
    if let Some(context) = &frame.imgui_context {
        CachedWidgets::new(context, frame.ui).button_with_size(label, size)
    } else {
        frame.ui.button_with_size(label, size)
    }
}

fn draw_game_font_text(
    frame: &ImguiFrameState<'_>,
    font_slot: usize,
    [x, y]: [f32; 2],
    color: [f32; 4],
    text: &str,
) {
    let font = radiance::imgui::game_font(font_slot).unwrap_or_else(|| frame.ui.fonts().fonts()[0]);
    let _font = frame.ui.push_font(font);
    let scale = if frame.dpi_scale > 0. {
        frame.dpi_scale
    } else {
        1.
    };
    let position = [x * scale, y * scale];
    // ImGui's current font size already includes the active scaling.
    if frame.imgui_context.as_ref().is_some_and(|context| {
        context.draw_cached_text(
            frame.ui,
            frame.positioned_layer,
            position,
            frame.ui.current_font_size(),
            0.,
            color,
            text,
        )
    }) {
        return;
    }
    frame.positioned_layer.draw_list(frame.ui).add_text(
        position,
        imgui::ImColor32::from(color),
        text,
    );
}

fn draw_sized_text(
    position: [f32; 2],
    size: f32,
    wrap_width: f32,
    color: [f32; 4],
    text: &str,
    font: impl FnOnce(&imgui::Ui) -> Option<imgui::FontId>,
) {
    let [x, y] = position;
    if ![x, y, size, wrap_width].iter().all(|v| v.is_finite()) || size <= 0. || text.is_empty() {
        return;
    }
    with_frame("draw_sized_text", |f| {
        let _font = font(f.ui).map(|id| f.ui.push_font(id));
        let dpi = if f.dpi_scale.is_finite() && f.dpi_scale > 0. {
            f.dpi_scale
        } else {
            1.
        };
        if f.imgui_context.as_ref().is_some_and(|context| {
            context.draw_cached_text(
                f.ui,
                f.positioned_layer,
                [x * dpi, y * dpi],
                size * dpi,
                wrap_width * dpi,
                color,
                text,
            )
        }) {
            return;
        }
        let [r, g, b, a] = color;
        let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits();
        unsafe {
            imgui::sys::ImDrawList_AddText_FontPtr(
                f.positioned_layer.raw_draw_list(),
                imgui::sys::igGetFont(),
                size * dpi,
                imgui::sys::ImVec2 {
                    x: x * dpi,
                    y: y * dpi,
                },
                color,
                text.as_ptr().cast(),
                text.as_ptr().add(text.len()).cast(),
                wrap_width.max(0.) * dpi,
                std::ptr::null(),
            );
        }
    });
}

impl IUiHostImpl for ImguiUiHost {
    fn window(&self, title: &str, w: f32, h: f32, flags: i32, body: ComRc<IAction>) {
        with_frame("window", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.window(title)
                .size([w, h], imgui::Condition::FirstUseEver)
                .flags(imgui::WindowFlags::from_bits_truncate(flags as u32))
                .build(|| {
                    body.invoke();
                });
        });
    }

    fn window_centered(&self, title: &str, w: f32, h: f32, body: ComRc<IAction>) {
        with_frame("window_centered", |f| {
            let [w, h] = f.scaled_size(w, h);
            let [display_w, display_h] = f.ui.io().display_size;
            let cx = (display_w - w) / 2.0;
            let cy = (display_h - h) / 2.0;
            f.ui.window(title)
                .size([w, h], imgui::Condition::Always)
                .position([cx, cy], imgui::Condition::Always)
                .movable(false)
                .title_bar(false)
                .build(|| {
                    body.invoke();
                });
        });
    }

    fn window_centered_closable(&self, title: &str, w: f32, h: f32, body: ComRc<IAction>) -> bool {
        with_frame("window_centered_closable", |f| {
            let [w, h] = f.scaled_size(w, h);
            let [display_w, display_h] = f.ui.io().display_size;
            let cx = (display_w - w) / 2.0;
            let cy = (display_h - h) / 2.0;
            let mut open = true;
            f.ui.window(title)
                .size([w, h], imgui::Condition::Always)
                .position([cx, cy], imgui::Condition::Always)
                .movable(false)
                .collapsible(false)
                .opened(&mut open)
                .build(|| {
                    body.invoke();
                });
            !open
        })
        .unwrap_or(false)
    }

    fn window_fullscreen(&self, title: &str, flags: i32, body: ComRc<IAction>) {
        with_frame("window_fullscreen", |f| {
            let display = f.ui.io().display_size;
            let chrome = imgui::WindowFlags::NO_TITLE_BAR
                | imgui::WindowFlags::NO_RESIZE
                | imgui::WindowFlags::NO_MOVE
                | imgui::WindowFlags::NO_COLLAPSE
                | imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | imgui::WindowFlags::NO_NAV_FOCUS
                | imgui::WindowFlags::NO_SCROLLBAR
                | imgui::WindowFlags::NO_SCROLL_WITH_MOUSE;
            let extra = imgui::WindowFlags::from_bits_truncate(flags as u32);
            let pad_token =
                f.ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
            let rounding_token = f.ui.push_style_var(imgui::StyleVar::WindowRounding(0.0));
            let border_token = f.ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
            f.ui.window(title)
                .position([0.0, 0.0], imgui::Condition::Always)
                .size(display, imgui::Condition::Always)
                .flags(chrome | extra)
                .build(|| {
                    body.invoke();
                });
            border_token.pop();
            rounding_token.pop();
            pad_token.pop();
        });
    }

    fn begin_window_fullscreen(&self, title: &str, flags: i32) {
        with_frame("begin_window_fullscreen", |f| {
            let display = f.ui.io().display_size;
            let chrome = imgui::WindowFlags::NO_TITLE_BAR
                | imgui::WindowFlags::NO_RESIZE
                | imgui::WindowFlags::NO_MOVE
                | imgui::WindowFlags::NO_COLLAPSE
                | imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | imgui::WindowFlags::NO_NAV_FOCUS
                | imgui::WindowFlags::NO_SCROLLBAR
                | imgui::WindowFlags::NO_SCROLL_WITH_MOUSE;
            let extra = imgui::WindowFlags::from_bits_truncate(flags as u32);
            let title = CString::new(title).expect("window title cannot contain NUL");
            unsafe {
                imgui::sys::igPushStyleVar_Vec2(
                    imgui::sys::ImGuiStyleVar_WindowPadding as i32,
                    imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
                );
                imgui::sys::igPushStyleVar_Float(
                    imgui::sys::ImGuiStyleVar_WindowRounding as i32,
                    0.0,
                );
                imgui::sys::igPushStyleVar_Float(
                    imgui::sys::ImGuiStyleVar_WindowBorderSize as i32,
                    0.0,
                );
                imgui::sys::igSetNextWindowPos(
                    imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
                    imgui::sys::ImGuiCond_Always as i32,
                    imgui::sys::ImVec2 { x: 0.0, y: 0.0 },
                );
                imgui::sys::igSetNextWindowSize(
                    imgui::sys::ImVec2 {
                        x: display[0],
                        y: display[1],
                    },
                    imgui::sys::ImGuiCond_Always as i32,
                );
                imgui::sys::igBegin(
                    title.as_ptr(),
                    std::ptr::null_mut(),
                    (chrome | extra).bits() as imgui::sys::ImGuiWindowFlags,
                );
            }
            f.fullscreen_window_depth
                .set(f.fullscreen_window_depth.get() + 1);
        });
    }

    fn end_window_fullscreen(&self) {
        with_frame("end_window_fullscreen", |f| {
            if f.fullscreen_window_depth.get() == 0 {
                log::error!("end_window_fullscreen called without a matching begin");
                return;
            }
            unsafe {
                imgui::sys::igEnd();
                imgui::sys::igPopStyleVar(3);
            }
            f.fullscreen_window_depth
                .set(f.fullscreen_window_depth.get() - 1);
        });
    }

    fn child_window(&self, id: &str, w: f32, h: f32, body: ComRc<IAction>) {
        with_frame("child_window", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.child_window(id).size([w, h]).build(|| {
                body.invoke();
            });
        });
    }

    fn table(&self, id: &str, cols: i32, body: ComRc<IAction>) {
        with_frame("table", |f| {
            // Disambiguate against repeat table ids per imgui's
            // BeginTable invariant (same id requires same column
            // count). Per-frame monotonic counter scoped to this
            // frame's IUiHost.
            let n = f.table_counter.get();
            f.table_counter.set(n + 1);
            let table_id = format!("{}##ui_host_table_{}", id, n);
            if let Some(_t) = f.ui.begin_table(&table_id, cols as usize) {
                body.invoke();
            }
        });
    }

    fn tab_bar(&self, id: &str, body: ComRc<IAction>) {
        with_frame("tab_bar", |f| {
            let bar = imgui::TabBar::new(id).flags(
                imgui::TabBarFlags::REORDERABLE
                    | imgui::TabBarFlags::FITTING_POLICY_DEFAULT
                    | imgui::TabBarFlags::AUTO_SELECT_NEW_TABS,
            );
            bar.build(f.ui, || {
                body.invoke();
            });
        });
    }

    fn tree_node(&self, label: &str, body: ComRc<IAction>) {
        with_frame("tree_node", |f| {
            if let Some(_node) =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .push()
            {
                body.invoke();
            }
        });
    }

    fn group(&self, body: ComRc<IAction>) {
        with_frame("group", |f| {
            f.ui.group(|| {
                body.invoke();
            });
        });
    }

    fn style_alpha(&self, alpha: f32, body: ComRc<IAction>) {
        with_frame("style_alpha", |f| {
            let token = f.ui.push_style_var(imgui::StyleVar::Alpha(alpha));
            body.invoke();
            token.pop();
        });
    }

    fn clip_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, body: ComRc<IAction>) {
        let _ = with_frame("clip_rect", |f| {
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let min = imgui::sys::ImVec2 {
                x: x0 * s,
                y: y0 * s,
            };
            let max = imgui::sys::ImVec2 {
                x: x1 * s,
                y: y1 * s,
            };

            // The script UI layer draws through two lists: cursor-positioned
            // Clip both window widgets and positioned art. Use a raw list
            // push so body can acquire its own DrawListMut without panicking.
            unsafe {
                let positioned = f.positioned_layer.raw_draw_list();
                // PushClipRect marks the current window as written. Absolute
                // canvases must not activate imgui's implicit "Debug" window.
                let window = imgui::sys::igGetCurrentWindowRead();
                let clip_window = !window.is_null() && !(*window).IsFallbackWindow;
                if clip_window {
                    imgui::sys::igPushClipRect(min, max, true);
                }
                if !positioned.is_null() {
                    imgui::sys::ImDrawList_PushClipRect(positioned, min, max, true);
                }

                body.invoke();

                if !positioned.is_null() {
                    imgui::sys::ImDrawList_PopClipRect(positioned);
                }
                if clip_window {
                    imgui::sys::igPopClipRect();
                }
            }
        });
    }

    fn with_font(&self, font_idx: i32, body: ComRc<IAction>) {
        with_frame("with_font", |f| {
            let font = f
                .fonts
                .get(font_idx as usize)
                .copied()
                .unwrap_or_else(|| f.ui.fonts().fonts()[0]);
            let token = f.ui.push_font(font);
            body.invoke();
            token.pop();
        });
    }
    fn tab_item(&self, label: &str, closable: bool, body: ComRc<IAction>) -> bool {
        with_frame("tab_item", |f| {
            let mut opened = true;
            let item = if closable {
                imgui::TabItem::new(label).opened(&mut opened)
            } else {
                imgui::TabItem::new(label)
            };
            item.build(f.ui, || {
                body.invoke();
            });
            // `opened` is set to false by imgui-rs when the user
            // clicks the close button on this frame. If the script
            // declared the tab as non-closable, never report a close.
            closable && !opened
        })
        .unwrap_or(false)
    }

    fn same_line(&self) {
        let _ = with_frame("same_line", |f| f.ui.same_line());
    }

    fn dummy(&self, w: f32, h: f32) {
        let _ = with_frame("dummy", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.dummy([w, h]);
        });
    }

    fn spacer(&self, w: f32, h: f32) {
        let _ = with_frame("spacer", |f| {
            let [w, h] = f.scaled_size(w, h);
            f.ui.dummy([w, h]);
        });
    }

    fn table_next_column(&self) {
        let _ = with_frame("table_next_column", |f| f.ui.table_next_column());
    }

    fn text(&self, s: &str) {
        let _ = with_frame("text", |f| flow_text(f, s));
    }

    fn text_with_font(&self, font_idx: i32, s: &str) {
        let _ = with_frame("text_with_font", |f| {
            let font = f
                .fonts
                .get(font_idx as usize)
                .copied()
                .unwrap_or_else(|| f.ui.fonts().fonts()[0]);
            let _font = f.ui.push_font(font);
            flow_text(f, s);
        });
    }

    fn button(&self, label: &str, w: f32, h: f32) -> bool {
        with_frame("button", |f| flow_button(f, label, w, h)).unwrap_or(false)
    }

    fn button_enabled(&self, label: &str, w: f32, h: f32, enabled: bool) -> bool {
        with_frame("button_enabled", |f| {
            let _disabled = f.ui.begin_disabled(!enabled);
            flow_button(f, label, w, h)
        })
        .unwrap_or(false)
    }

    fn checkbox(&self, label: &str, value: bool) -> bool {
        with_frame("checkbox", |f| {
            let mut v = value;
            if let Some(context) = &f.imgui_context {
                CachedWidgets::new(context, f.ui).checkbox(label, &mut v);
            } else {
                f.ui.checkbox(label, &mut v);
            }
            v
        })
        .unwrap_or(value)
    }

    fn slider_int(&self, label: &str, value: i32, min: i32, max: i32) -> i32 {
        with_frame("slider_int", |f| {
            let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
            let mut v = value.clamp(lo, hi);
            f.ui.slider_config(label, lo, hi).build(&mut v);
            v
        })
        .unwrap_or(value)
    }

    fn input_text(&self, label: &str, value: &str) -> &str {
        let mut text = value.to_owned();
        with_frame("input_text", |f| {
            f.ui.input_text(label, &mut text).build();
        });
        *self.input_text_result.borrow_mut() = text;
        // The dispatcher copies the result before the next single-threaded UI call.
        unsafe { (*self.input_text_result.as_ptr()).as_str() }
    }

    fn modal_popup(&self, title: &str, body: ComRc<IAction>) {
        with_frame("modal_popup", |f| {
            f.ui.open_popup(title);
            f.ui.modal_popup(title, || body.invoke());
        });
    }

    fn close_current_popup(&self) {
        with_frame("close_current_popup", |f| f.ui.close_current_popup());
    }

    fn set_next_item_width(&self, w: f32) {
        let _ = with_frame("set_next_item_width", |f| {
            let scaled = if w >= 0.0 {
                f.scaled_size(w, 0.0)[0]
            } else {
                w
            };
            f.ui.set_next_item_width(scaled);
        });
    }

    fn image(&self, texture_com_id: i32, w: f32, h: f32) {
        let _ = with_frame("image", |f| {
            let [w, h] = f.scaled_size(w, h);
            let id = f.textures.borrow_mut().resolve(texture_com_id as i64);
            match id {
                Some(texture_id) => imgui::Image::new(texture_id, [w, h]).build(f.ui),
                None if texture_com_id >= 0 => {
                    imgui::Image::new(imgui::TextureId::new(texture_com_id as usize), [w, h])
                        .build(f.ui)
                }
                None => f.ui.text("[missing texture]"),
            }
        });
    }

    fn image_fit(&self, texture_com_id: i32, src_w: f32, src_h: f32) {
        let _ = with_frame("image_fit", |f| {
            if src_w <= 0.0 || src_h <= 0.0 {
                return;
            }
            let texture_id = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture_id) = texture_id else {
                f.ui.text("[missing texture]");
                return;
            };
            let [avail_w, avail_h] = f.ui.content_region_avail();
            if avail_w <= 0.0 || avail_h <= 0.0 {
                return;
            }
            let scale = (avail_w / src_w).min(avail_h / src_h);
            let target = [src_w * scale, src_h * scale];
            let cursor = f.ui.cursor_pos();
            f.ui.set_cursor_pos([
                cursor[0] + (avail_w - target[0]) * 0.5,
                cursor[1] + (avail_h - target[1]) * 0.5,
            ]);
            imgui::Image::new(texture_id, target).build(f.ui);
        });
    }

    fn image_uv(&self, texture_com_id: i32, w: f32, h: f32, u0: f32, v0: f32, u1: f32, v1: f32) {
        let _ = with_frame("image_uv", |f| {
            let [w, h] = f.scaled_size(w, h);
            let id = f.textures.borrow_mut().resolve(texture_com_id as i64);
            let texture_id = match id {
                Some(id) => id,
                None if texture_com_id >= 0 => imgui::TextureId::new(texture_com_id as usize),
                None => {
                    f.ui.text("[missing texture]");
                    return;
                }
            };
            imgui::Image::new(texture_id, [w, h])
                .uv0([u0, v0])
                .uv1([u1, v1])
                .build(f.ui);
        });
    }

    fn multiline_text(&self, content: &str, w: f32, h: f32) {
        let _ = with_frame("multiline_text", |f| {
            let n = f.multiline_counter.get();
            f.multiline_counter.set(n + 1);
            let id = format!("##ui_host_multi_{}", n);
            let [w, h] = f.scaled_size(w, h);
            // Uncached read-only viewer: recomputes line offsets every
            // frame, so it is O(content length) per frame and only
            // suitable for small/transient text. For large or persistent
            // content (file dumps, logs, structured JSON) callers MUST
            // use `set_text_buffer` (once) + `show_text_buffer` (per
            // frame) instead — that path keeps the big string off the
            // per-frame FFI boundary and caches the line offsets.
            radiance::perf::time("editor.multiline_text_us", || {
                let mut ranges = Vec::new();
                compute_line_ranges(content, &mut ranges);
                render_clipped_lines(f, &id, w, h, content, &ranges);
            });
        });
    }

    fn set_text_buffer(&self, key: i32, content: &str) {
        // Copies the (possibly multi-MB) string across the FFI boundary
        // once and precomputes its line offsets. Scripts call this only
        // when a buffer's content changes — never per frame — so this
        // O(content length) work happens once per open/switch, not per
        // frame.
        radiance::perf::time("editor.text_buffer_set_us", || {
            let mut reg = self.text_buffers.borrow_mut();
            reg.tick += 1;
            let tick = reg.tick;

            // Evict the least-recently-shown buffer before inserting a
            // brand-new key at capacity, so closed tabs don't pile up.
            if !reg.buffers.contains_key(&key) && reg.buffers.len() >= TEXT_BUFFER_CAP {
                if let Some(victim) = reg
                    .buffers
                    .iter()
                    .min_by_key(|(_, b)| b.last_shown)
                    .map(|(k, _)| *k)
                {
                    reg.buffers.remove(&victim);
                }
            }

            let entry = reg.buffers.entry(key).or_insert_with(|| TextBuffer {
                content: String::new(),
                line_ranges: Vec::new(),
                last_shown: tick,
            });
            if entry.content.as_str() != content {
                entry.content.clear();
                entry.content.push_str(content);
                compute_line_ranges(&entry.content, &mut entry.line_ranges);
            }
            entry.last_shown = tick;
        });
    }

    fn show_text_buffer(&self, key: i32, w: f32, h: f32) -> bool {
        with_frame("show_text_buffer", |f| {
            let n = f.multiline_counter.get();
            f.multiline_counter.set(n + 1);
            let id = format!("##ui_host_textbuf_{}", n);
            let [w, h] = f.scaled_size(w, h);
            radiance::perf::time("editor.text_buffer_show_us", || {
                let mut reg = self.text_buffers.borrow_mut();
                reg.tick += 1;
                let tick = reg.tick;
                if let Some(buf) = reg.buffers.get_mut(&key) {
                    buf.last_shown = tick;
                    render_clipped_lines(f, &id, w, h, &buf.content, &buf.line_ranges);
                    true
                } else {
                    false
                }
            })
        })
        .unwrap_or(false)
    }

    fn copy_text_buffer(&self, key: i32) {
        // The clipped viewer renders non-selectable `ui.text` lines (the
        // trade-off for O(visible-lines) rendering), so this is how the
        // user copies the full content. The buffer is already host-side,
        // so nothing large crosses the FFI boundary.
        let _ = with_frame("copy_text_buffer", |f| {
            let reg = self.text_buffers.borrow();
            if let Some(buf) = reg.buffers.get(&key) {
                f.ui.set_clipboard_text(&buf.content);
            }
        });
    }

    fn tree_leaf(&self, label: &str, selected: bool) -> bool {
        with_frame("tree_leaf", |f| {
            let _node =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .leaf(true)
                    .selected(selected)
                    .push();
            f.ui.is_item_clicked()
        })
        .unwrap_or(false)
    }

    fn tree_leaf_colored(
        &self,
        label: &str,
        selected: bool,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) -> bool {
        with_frame("tree_leaf_colored", |f| {
            let _color = f.ui.push_style_color(imgui::StyleColor::Text, [r, g, b, a]);
            let _node =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .leaf(true)
                    .selected(selected)
                    .push();
            f.ui.is_item_clicked()
        })
        .unwrap_or(false)
    }

    fn list_clipped(&self, count: i32, body: ComRc<IAction>) {
        with_frame("list_clipped", |f| {
            if count <= 0 {
                return;
            }
            // Time the full clipped section (begin + per-row body
            // invocations + end). Cheap when perf is disabled (no
            // syscalls/allocations).
            radiance::perf::time("editor.tree.render_us", || {
                let prev = f.list_clipped_index.replace(-1);
                let clipper = imgui::ListClipper::new(count);
                let tok = clipper.begin(f.ui);
                let mut visible: u64 = 0;
                for row in tok.iter() {
                    f.list_clipped_index.set(row);
                    body.invoke();
                    visible = visible.saturating_add(1);
                }
                f.list_clipped_index.set(prev);
                radiance::perf::count("editor.ui.list_clipped.rows", visible);
            });
        });
    }

    fn list_clipped_index(&self) -> i32 {
        with_frame("list_clipped_index", |f| f.list_clipped_index.get()).unwrap_or(-1)
    }

    fn tree_node_open(&self, label: &str) -> bool {
        with_frame("tree_node_open", |f| {
            let token =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .push();
            let is_open = token.is_some();
            // Defuse the RAII drop guard: the matching `tree_pop`
            // (called by the script after rendering the body) issues
            // the real `igTreePop`. Dropping the token here would
            // pop the imgui scope before the body widgets are
            // submitted, which is exactly what we don't want.
            std::mem::forget(token);
            is_open
        })
        .unwrap_or(false)
    }

    fn tree_node_open_colored(&self, label: &str, r: f32, g: f32, b: f32, a: f32) -> bool {
        with_frame("tree_node_open_colored", |f| {
            let color = f.ui.push_style_color(imgui::StyleColor::Text, [r, g, b, a]);
            let token =
                f.ui.tree_node_config(label)
                    .flags(imgui::TreeNodeFlags::SPAN_FULL_WIDTH)
                    .push();
            drop(color);
            let is_open = token.is_some();
            std::mem::forget(token);
            is_open
        })
        .unwrap_or(false)
    }

    fn tree_pop(&self) {
        let _ = with_frame("tree_pop", |_f| {
            // imgui-rs only exposes TreePop via the RAII token, but
            // it's a thin wrapper over `igTreePop`. We invoke the
            // sys binding directly so callers can pair manually.
            unsafe { imgui::sys::igTreePop() }
        });
    }

    fn is_item_hovered(&self) -> bool {
        with_frame("is_item_hovered", |f| f.ui.is_item_hovered()).unwrap_or(false)
    }

    fn mouse_down(&self, button: i32) -> bool {
        with_frame("mouse_down", |f| {
            f.ui.is_mouse_down(map_mouse_button(button))
        })
        .unwrap_or(false)
    }

    fn mouse_clicked(&self, button: i32) -> bool {
        with_frame("mouse_clicked", |f| {
            f.ui.is_mouse_clicked(map_mouse_button(button))
        })
        .unwrap_or(false)
    }

    fn time_milliseconds(&self) -> i32 {
        with_frame("time_milliseconds", |f| {
            ((f.ui.time() * 1000.) as u64 & 0x7fffffff) as i32
        })
        .unwrap_or(0)
    }

    fn mouse_drag_delta_x(&self, button: i32) -> f32 {
        with_frame("mouse_drag_delta_x", |f| {
            f.ui.mouse_drag_delta_with_button(map_mouse_button(button))[0]
        })
        .unwrap_or(0.0)
    }

    fn mouse_drag_delta_y(&self, button: i32) -> f32 {
        with_frame("mouse_drag_delta_y", |f| {
            f.ui.mouse_drag_delta_with_button(map_mouse_button(button))[1]
        })
        .unwrap_or(0.0)
    }

    fn reset_mouse_drag_delta(&self, button: i32) {
        let _ = with_frame("reset_mouse_drag_delta", |f| {
            f.ui.reset_mouse_drag_delta(map_mouse_button(button))
        });
    }

    fn mouse_wheel(&self) -> f32 {
        with_frame("mouse_wheel", |f| f.ui.io().mouse_wheel).unwrap_or(0.0)
    }

    fn mouse_pos_x(&self) -> f32 {
        with_frame("mouse_pos_x", |f| {
            let x = f.ui.io().mouse_pos[0];
            if f.dpi_scale > 0.0 {
                x / f.dpi_scale
            } else {
                x
            }
        })
        .unwrap_or(0.0)
    }

    fn mouse_pos_y(&self) -> f32 {
        with_frame("mouse_pos_y", |f| {
            let y = f.ui.io().mouse_pos[1];
            if f.dpi_scale > 0.0 {
                y / f.dpi_scale
            } else {
                y
            }
        })
        .unwrap_or(0.0)
    }

    fn content_region_avail_x(&self) -> i32 {
        with_frame("content_region_avail_x", |f| {
            let [w, _] = f.ui.content_region_avail();
            // Return in script-side (unscaled) units to match how
            // widgets accept sizes; the value is meant to be fed back
            // into `image(...)` (which scales it via `scaled_size`) or
            // `IRenderTarget.resize(int, int)`.
            let logical = if f.dpi_scale > 0.0 {
                w / f.dpi_scale
            } else {
                w
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn content_region_avail_y(&self) -> i32 {
        with_frame("content_region_avail_y", |f| {
            let [_, h] = f.ui.content_region_avail();
            let logical = if f.dpi_scale > 0.0 {
                h / f.dpi_scale
            } else {
                h
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn fill_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, g: f32, b: f32, a: f32) {
        let _ = with_frame("fill_rect", |f| {
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a);
            f.positioned_layer
                .draw_list(f.ui)
                .add_rect([x0 * s, y0 * s], [x1 * s, y1 * s], color)
                .filled(true)
                .build();
        });
    }

    fn image_rect(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
    ) {
        self.image_rect_tinted(
            texture_com_id,
            x0,
            y0,
            x1,
            y1,
            u0,
            v0,
            u1,
            v1,
            1.,
            1.,
            1.,
            1.,
        );
    }

    fn image_rect_tinted(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) {
        let _ = with_frame("image_rect_tinted", |f| {
            let texture_id = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture_id) = texture_id else {
                return;
            };
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            f.positioned_layer
                .draw_list(f.ui)
                .add_image(texture_id, [x0 * s, y0 * s], [x1 * s, y1 * s])
                .uv_min([u0, v0])
                .uv_max([u1, v1])
                .col([r, g, b, a * unsafe { (*imgui::sys::igGetStyle()).Alpha }])
                .build();
        });
    }

    fn image_rotated(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        pivot_x: f32,
        pivot_y: f32,
        radians: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
    ) {
        let _ = with_frame("image_rotated", |f| {
            let texture_id = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture_id) = texture_id else {
                return;
            };
            let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let (sin, cos) = radians.sin_cos();
            let point = |x: f32, y: f32| {
                [
                    (pivot_x + (x - pivot_x) * cos - (y - pivot_y) * sin) * scale,
                    (pivot_y + (x - pivot_x) * sin + (y - pivot_y) * cos) * scale,
                ]
            };
            f.positioned_layer
                .draw_list(f.ui)
                .add_image_quad(
                    texture_id,
                    point(x0, y0),
                    point(x1, y0),
                    point(x1, y1),
                    point(x0, y1),
                )
                .uv([u0, v0], [u1, v0], [u1, v1], [u0, v1])
                .build();
        });
    }

    fn image_batch(&self, kinds: &[i32], texture_com_ids: &[i32], commands: &[f32]) {
        if kinds.len() != texture_com_ids.len() || commands.len() != kinds.len() * 12 {
            log::warn!(
                "IUiHost::image_batch rejected mismatched lengths: kinds={}, textures={}, commands={}",
                kinds.len(),
                texture_com_ids.len(),
                commands.len()
            );
            return;
        }
        if kinds.iter().any(|kind| !matches!(kind, 0 | 1)) {
            log::warn!("IUiHost::image_batch rejected an unknown command kind");
            return;
        }
        let _ = with_frame("image_batch", |f| {
            submit_image_batch(f, kinds, texture_com_ids, commands);
        });
    }

    fn image_batch_clipped(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        kinds: &[i32],
        texture_com_ids: &[i32],
        commands: &[f32],
    ) {
        if kinds.len() != texture_com_ids.len() || commands.len() != kinds.len() * 12 {
            log::warn!("IUiHost::image_batch_clipped rejected mismatched lengths");
            return;
        }
        if kinds.iter().any(|kind| !matches!(kind, 0 | 1)) {
            log::warn!("IUiHost::image_batch_clipped rejected an unknown command kind");
            return;
        }
        let _ = with_frame("image_batch_clipped", |f| {
            let scale = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            let min = imgui::sys::ImVec2 {
                x: x0 * scale,
                y: y0 * scale,
            };
            let max = imgui::sys::ImVec2 {
                x: x1 * scale,
                y: y1 * scale,
            };
            unsafe {
                let bg = f.positioned_layer.raw_draw_list();
                if !bg.is_null() {
                    imgui::sys::ImDrawList_PushClipRect(bg, min, max, true);
                }
                submit_image_batch(f, kinds, texture_com_ids, commands);
                if !bg.is_null() {
                    imgui::sys::ImDrawList_PopClipRect(bg);
                }
            }
        });
    }

    fn image_rect_additive(
        &self,
        texture_com_id: i32,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) {
        let _ = with_frame("image_rect_additive", |f| {
            let texture = f
                .textures
                .borrow_mut()
                .resolve(texture_com_id as i64)
                .or_else(|| {
                    (texture_com_id >= 0).then(|| imgui::TextureId::new(texture_com_id as usize))
                });
            let Some(texture) = texture else { return };
            let s = if f.dpi_scale > 0.0 { f.dpi_scale } else { 1.0 };
            radiance::imgui::additive::add_image(radiance::imgui::additive::OverlayImage {
                rotation: 0.0,
                blend: radiance::imgui::additive::OverlayBlend::Additive,
                texture,
                rect: [x0 * s, y0 * s, x1 * s, y1 * s],
                uv: [u0, v0, u1, v1],
                color: [r, g, b, a],
            });
        });
    }

    fn text_at(&self, x: f32, y: f32, r: f32, g: f32, b: f32, a: f32, s: &str) {
        let _ = with_frame("text_at", |f| {
            draw_game_font_text(
                f,
                radiance::imgui::GameFontSize::LARGE,
                [x, y],
                [r, g, b, a],
                s,
            );
        });
    }

    fn game_font_size(&self) -> f32 {
        with_frame("game_font_size", |f| {
            let Some(font) = radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
            else {
                return 0.0;
            };
            let size =
                f.ui.fonts()
                    .get_font(font)
                    .map(|fnt| fnt.font_size)
                    .unwrap_or(0.0);
            if f.dpi_scale > 0.0 {
                size / f.dpi_scale
            } else {
                size
            }
        })
        .unwrap_or(0.0)
    }

    fn text_at_small(&self, x: f32, y: f32, r: f32, g: f32, b: f32, a: f32, s: &str) {
        let _ = with_frame("text_at_small", |f| {
            draw_game_font_text(
                f,
                radiance::imgui::GameFontSize::SMALL,
                [x, y],
                [r, g, b, a],
                s,
            );
        });
    }

    fn game_font_size_small(&self) -> f32 {
        with_frame("game_font_size_small", |f| {
            let Some(font) = radiance::imgui::game_font(radiance::imgui::GameFontSize::SMALL)
            else {
                return 0.0;
            };
            let size =
                f.ui.fonts()
                    .get_font(font)
                    .map(|fnt| fnt.font_size)
                    .unwrap_or(0.0);
            if f.dpi_scale > 0.0 {
                size / f.dpi_scale
            } else {
                size
            }
        })
        .unwrap_or(0.0)
    }

    fn text_at_size(&self, x: f32, y: f32, size: f32, r: f32, g: f32, b: f32, a: f32, s: &str) {
        draw_sized_text([x, y], size, 0., [r, g, b, a], s, |ui| {
            Some(radiance::imgui::regular_game_font(ui))
        });
    }

    fn text_at_native(
        &self,
        font_idx: i32,
        x: f32,
        y: f32,
        size: f32,
        width: f32,
        line_space: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        s: &str,
    ) {
        if ![x, y, size, width, line_space]
            .iter()
            .all(|v| v.is_finite())
            || size <= 0.
        {
            return;
        }
        with_frame("text_at_native", |f| {
            let (font, draw_size, line_height) = native_text_font(f.ui, font_idx, size);
            let _font = f.ui.push_font(font);
            let advance = |ch: char| {
                let mut buffer = [0; 4];
                positioned_text_advance(f, draw_size, ch.encode_utf8(&mut buffer))
            };
            let scale = if f.dpi_scale > 0. { f.dpi_scale } else { 1. };
            for (line, text) in native_text_lines(s, width, advance).iter().enumerate() {
                let position = [
                    x * scale,
                    (y + line as f32 * (line_height + line_space)) * scale,
                ];
                if f.imgui_context.as_ref().is_some_and(|context| {
                    context.draw_cached_text(
                        f.ui,
                        f.positioned_layer,
                        position,
                        draw_size * scale,
                        0.,
                        [r, g, b, a],
                        text,
                    )
                }) {
                    continue;
                }
                unsafe {
                    imgui::sys::ImDrawList_AddText_FontPtr(
                        f.positioned_layer.raw_draw_list(),
                        imgui::sys::igGetFont(),
                        draw_size * scale,
                        imgui::sys::ImVec2 {
                            x: position[0],
                            y: position[1],
                        },
                        imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits(),
                        text.as_ptr().cast(),
                        text.as_ptr().add(text.len()).cast(),
                        0.,
                        std::ptr::null(),
                    );
                }
            }
        });
    }

    fn text_at_native_sc(
        &self,
        font_idx: i32,
        x: f32,
        y: f32,
        size: f32,
        width: f32,
        line_space: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        s: &str,
    ) {
        if ![x, y, size, width, line_space]
            .iter()
            .all(|v| v.is_finite())
            || size <= 0.
        {
            return;
        }
        let formatted = with_frame("text_at_native_sc", |f| {
            self.layout_native_sc(f, font_idx, size, width, [r, g, b, a], s)
        });
        if let Some((line_height, lines)) = formatted {
            for (line, runs) in lines.into_iter().enumerate() {
                for run in runs {
                    self.text_at_native(
                        font_idx,
                        x + run.x,
                        y + line as f32 * (line_height + line_space),
                        size,
                        0.,
                        line_space,
                        run.color[0],
                        run.color[1],
                        run.color[2],
                        run.color[3],
                        &run.text,
                    );
                }
            }
        }
    }

    fn text_height_native_sc(
        &self,
        font_idx: i32,
        size: f32,
        width: f32,
        line_space: f32,
        s: &str,
    ) -> f32 {
        if s.is_empty() || size <= 0. || ![size, width, line_space].iter().all(|v| v.is_finite()) {
            return 0.;
        }
        with_frame("text_height_native_sc", |f| {
            let (line_height, lines) = self.layout_native_sc(f, font_idx, size, width, [1.; 4], s);
            super::text::spaced_text_height(lines.len(), line_height, line_space)
        })
        .unwrap_or(0.)
    }

    fn pixel_aligned_native(&self, value: f32) -> f32 {
        with_frame("pixel_aligned_native", |f| {
            self.rich_text_formatter.align_pixel(value, f.dpi_scale)
        })
        .unwrap_or(value)
    }

    fn text_line_height_native(&self, font_idx: i32, size: f32) -> f32 {
        if !size.is_finite() || size <= 0. {
            return 0.;
        }
        with_frame("text_line_height_native", |f| {
            native_text_font(f.ui, font_idx, size).2
        })
        .unwrap_or(0.)
    }

    fn text_width_native(&self, font_idx: i32, size: f32, s: &str) -> f32 {
        if !size.is_finite() || size <= 0. {
            return 0.;
        }
        with_frame("text_width_native", |f| {
            let (font, draw_size, _) = native_text_font(f.ui, font_idx, size);
            let _font = f.ui.push_font(font);
            s.lines()
                .map(|line| {
                    line.chars()
                        .map(|ch| {
                            let mut buffer = [0; 4];
                            positioned_text_advance(f, draw_size, ch.encode_utf8(&mut buffer))
                        })
                        .sum::<f32>()
                })
                .fold(0., f32::max)
        })
        .unwrap_or(0.)
    }

    fn dpi_scale(&self) -> f32 {
        with_frame("dpi_scale", |f| {
            if f.dpi_scale.is_finite() && f.dpi_scale > 0. {
                f.dpi_scale
            } else {
                1.
            }
        })
        .unwrap_or(1.)
    }

    fn delta_time(&self) -> f32 {
        with_frame("delta_time", |f| f.ui.io().delta_time).unwrap_or(0.)
    }

    fn text_width_size(&self, size: f32, s: &str) -> f32 {
        if !size.is_finite() || size <= 0. || s.is_empty() {
            return 0.;
        }
        with_frame("text_width_size", |f| {
            let _font = radiance::imgui::native_game_font().map(|(id, _)| f.ui.push_font(id));
            if let Some(bounds) = measure_positioned_text(f, size, 0., s) {
                return bounds[0];
            }
            let mut bounds = imgui::sys::ImVec2::default();
            unsafe {
                imgui::sys::ImFont_CalcTextSizeA(
                    &mut bounds,
                    imgui::sys::igGetFont(),
                    size,
                    f32::MAX,
                    0.0,
                    s.as_ptr().cast(),
                    s.as_ptr().add(s.len()).cast(),
                    std::ptr::null_mut(),
                );
            }
            bounds.x
        })
        .unwrap_or(0.)
    }

    fn text_height_size(&self, size: f32, wrap_width: f32, s: &str) -> f32 {
        if !size.is_finite() || size <= 0. {
            return 0.;
        }
        with_frame("text_height_size", |f| {
            let _font = radiance::imgui::native_game_font().map(|(id, _)| f.ui.push_font(id));
            let mut bounds = imgui::sys::ImVec2::default();
            let wrap = if wrap_width.is_finite() && wrap_width > 0. {
                wrap_width
            } else {
                0.0
            };
            if let Some(bounds) = measure_positioned_text(f, size, wrap, s) {
                return bounds[1];
            }
            unsafe {
                imgui::sys::ImFont_CalcTextSizeA(
                    &mut bounds,
                    imgui::sys::igGetFont(),
                    size,
                    f32::MAX,
                    wrap,
                    s.as_ptr().cast(),
                    s.as_ptr().add(s.len()).cast(),
                    std::ptr::null_mut(),
                );
            }
            bounds.y
        })
        .unwrap_or(size)
    }

    fn text_at_size_wrapped(
        &self,
        x: f32,
        y: f32,
        size: f32,
        wrap_width: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        s: &str,
    ) {
        draw_sized_text([x, y], size, wrap_width, [r, g, b, a], s, |_| {
            radiance::imgui::native_game_font().map(|(id, _)| id)
        });
    }

    fn style_color(&self, slot: i32, r: f32, g: f32, b: f32, a: f32, body: ComRc<IAction>) {
        with_frame("style_color", |f| {
            let token = f.ui.push_style_color(map_style_color(slot), [r, g, b, a]);
            body.invoke();
            token.pop();
        });
    }

    fn set_cursor_pos(&self, x: f32, y: f32) {
        let _ = with_frame("set_cursor_pos", |f| {
            // Mirror the `scaled_size` convention used by other
            // widgets: positive values are script-logical pixels
            // multiplied by `dpi_scale`; non-positive values pass
            // through unchanged so callers can emit imgui sentinels
            // like 0.0 or negative offsets if needed.
            let sx = scale_script_dimension(x, f.dpi_scale);
            let sy = scale_script_dimension(y, f.dpi_scale);
            f.ui.set_cursor_pos([sx, sy]);
        });
    }

    fn cursor_pos_x(&self) -> f32 {
        with_frame("cursor_pos_x", |f| {
            let [x, _] = f.ui.cursor_pos();
            if f.dpi_scale > 0.0 {
                x / f.dpi_scale
            } else {
                x
            }
        })
        .unwrap_or(0.0)
    }

    fn cursor_pos_y(&self) -> f32 {
        with_frame("cursor_pos_y", |f| {
            let [_, y] = f.ui.cursor_pos();
            if f.dpi_scale > 0.0 {
                y / f.dpi_scale
            } else {
                y
            }
        })
        .unwrap_or(0.0)
    }

    fn display_size_x(&self) -> i32 {
        with_frame("display_size_x", |f| {
            let [w, _] = f.ui.io().display_size;
            let logical = if f.dpi_scale > 0.0 {
                w / f.dpi_scale
            } else {
                w
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn display_size_y(&self) -> i32 {
        with_frame("display_size_y", |f| {
            let [_, h] = f.ui.io().display_size;
            let logical = if f.dpi_scale > 0.0 {
                h / f.dpi_scale
            } else {
                h
            };
            logical.max(0.0) as i32
        })
        .unwrap_or(0)
    }

    fn calc_text_size_x(&self, s: &str) -> f32 {
        with_frame("calc_text_size_x", |f| {
            let w = f
                .imgui_context
                .as_ref()
                .and_then(|context| {
                    context.measure_cached_text(
                        f.ui.current_font().id(),
                        f.ui.current_font_size(),
                        0.0,
                        s,
                    )
                })
                .map_or_else(|| f.ui.calc_text_size(s)[0], |[w, _]| w);
            if f.dpi_scale > 0.0 {
                w / f.dpi_scale
            } else {
                w
            }
        })
        .unwrap_or(0.0)
    }

    fn calc_text_size_y(&self, s: &str) -> f32 {
        with_frame("calc_text_size_y", |f| {
            let h = f
                .imgui_context
                .as_ref()
                .and_then(|context| {
                    context.measure_cached_text(
                        f.ui.current_font().id(),
                        f.ui.current_font_size(),
                        0.0,
                        s,
                    )
                })
                .map_or_else(|| f.ui.calc_text_size(s)[1], |[_, h]| h);
            if f.dpi_scale > 0.0 {
                h / f.dpi_scale
            } else {
                h
            }
        })
        .unwrap_or(0.0)
    }

    fn press_latch(&self) -> i32 {
        self.press_latch.get()
    }

    fn set_press_latch(&self, key: i32) {
        self.press_latch.set(key);
    }

    fn any_key_or_mouse_down(&self) -> bool {
        with_frame("any_key_or_mouse_down", |f| {
            let io = f.ui.io();
            io.keys_down.iter().any(|&k| k) || io.mouse_down.iter().any(|&k| k)
        })
        .unwrap_or(false)
    }

    fn dock_space(&self, root_id: &str, body: ComRc<IAction>) {
        with_frame("dock_space", |f| {
            // Use the main viewport's *work* area (pos/size) rather than
            // the raw display size: imgui shrinks the work region to
            // exclude the main menu bar (and any other viewport-level
            // decorations), so the dockspace no longer sits on top of
            // `main_menu_bar`. Falls back to the full display when the
            // viewport pointer is unexpectedly null.
            let (pos, size) = unsafe {
                let vp = imgui::sys::igGetMainViewport();
                if vp.is_null() {
                    let d = f.ui.io().display_size;
                    ([0.0, 0.0], d)
                } else {
                    let work_pos = (*vp).WorkPos;
                    let work_size = (*vp).WorkSize;
                    ([work_pos.x, work_pos.y], [work_size.x, work_size.y])
                }
            };
            let pad_token =
                f.ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
            let rounding_token = f.ui.push_style_var(imgui::StyleVar::WindowRounding(0.0));
            let border_token = f.ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
            let flags = imgui::WindowFlags::NO_TITLE_BAR
                | imgui::WindowFlags::NO_COLLAPSE
                | imgui::WindowFlags::NO_RESIZE
                | imgui::WindowFlags::NO_MOVE
                | imgui::WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | imgui::WindowFlags::NO_NAV_FOCUS
                | imgui::WindowFlags::NO_DOCKING;
            f.ui.window(&format!("##{}_host", root_id))
                .position(pos, imgui::Condition::Always)
                .size(size, imgui::Condition::Always)
                .flags(flags)
                .build(|| {
                    // Push WindowBg=transparent for the dockspace call only,
                    // mirroring `radiance_editor::MainPageDirector` so the
                    // central node stays see-through even when populated.
                    let bg_token =
                        f.ui.push_style_color(imgui::StyleColor::WindowBg, [0.0, 0.0, 0.0, 0.0]);
                    let id = dock_string_id(root_id);
                    unsafe {
                        imgui::sys::igDockSpace(
                            id,
                            imgui::sys::ImVec2::new(0.0, 0.0),
                            imgui::sys::ImGuiDockNodeFlags::from_le(
                                imgui::sys::ImGuiDockNodeFlags_PassthruCentralNode as i32,
                            ),
                            ::std::ptr::null::<imgui::sys::ImGuiWindowClass>(),
                        );
                    }
                    bg_token.pop();
                    body.invoke();
                });
            border_token.pop();
            rounding_token.pop();
            pad_token.pop();
        });
    }

    fn window_docked(&self, title: &str, body: ComRc<IAction>) {
        with_frame("window_docked", |f| {
            f.ui.window(title).build(|| {
                body.invoke();
            });
        });
    }

    fn dock_layout_once(
        &self,
        root_id: &str,
        left_window: &str,
        right_window: &str,
        bottom_window: &str,
        center_window: &str,
        left_ratio: f32,
        right_ratio: f32,
        bottom_ratio: f32,
    ) {
        // Idempotent: only seed the layout the first time we see this root_id.
        {
            let mut built = self.dock_layouts_built.borrow_mut();
            if built.contains(root_id) {
                return;
            }
            built.insert(root_id.to_string());
        }
        // Defer to imgui-sys's dock builder. We split off Left first,
        // then Right, then Bottom from the remaining centre node so the
        // ratios are taken with respect to the shrinking centre region.
        // This matches the typical 4-pane editor layout.
        let root = dock_string_id(root_id);
        let size = with_frame("dock_layout_once.size", |f| f.ui.io().display_size)
            .unwrap_or([1280.0, 720.0]);
        unsafe {
            imgui::sys::igDockBuilderRemoveNode(root);
            imgui::sys::igDockBuilderAddNode(
                root,
                imgui::sys::ImGuiDockNodeFlags::from_le(
                    imgui::sys::ImGuiDockNodeFlags_DockSpace as i32,
                ),
            );
            imgui::sys::igDockBuilderSetNodeSize(root, imgui::sys::ImVec2::new(size[0], size[1]));

            let mut left_id: imgui::sys::ImGuiID = 0;
            let mut center_after_left: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                root,
                imgui::sys::ImGuiDir_Left,
                left_ratio.clamp(0.05, 0.9),
                &mut left_id,
                &mut center_after_left,
            );

            let mut right_id: imgui::sys::ImGuiID = 0;
            let mut center_after_right: imgui::sys::ImGuiID = 0;
            // Ratio is relative to the remaining centre node, so scale
            // the user-provided fraction-of-total by 1/(1-left_ratio).
            let remaining_after_left = (1.0 - left_ratio).max(0.05);
            let right_rel = (right_ratio / remaining_after_left).clamp(0.05, 0.9);
            imgui::sys::igDockBuilderSplitNode(
                center_after_left,
                imgui::sys::ImGuiDir_Right,
                right_rel,
                &mut right_id,
                &mut center_after_right,
            );

            let mut bottom_id: imgui::sys::ImGuiID = 0;
            let mut center_id: imgui::sys::ImGuiID = 0;
            let remaining_centre = remaining_after_left * (1.0 - right_rel).max(0.05);
            let bottom_rel = if remaining_centre > 0.0 {
                (bottom_ratio / remaining_centre).clamp(0.05, 0.9)
            } else {
                0.25
            };
            imgui::sys::igDockBuilderSplitNode(
                center_after_right,
                imgui::sys::ImGuiDir_Down,
                bottom_rel,
                &mut bottom_id,
                &mut center_id,
            );

            dock_window(left_window, left_id);
            dock_window(right_window, right_id);
            dock_window(bottom_window, bottom_id);
            dock_window(center_window, center_id);

            imgui::sys::igDockBuilderFinish(root);
        }
    }

    fn dock_layout_assets_once(
        &self,
        root_id: &str,
        left_window: &str,
        right_window: &str,
        left_ratio: f32,
    ) {
        {
            let mut built = self.dock_layouts_built.borrow_mut();
            if built.contains(root_id) {
                return;
            }
            built.insert(root_id.to_string());
        }
        let root = dock_string_id(root_id);
        let size = with_frame("dock_layout_assets_once.size", |f| f.ui.io().display_size)
            .unwrap_or([1280.0, 720.0]);
        unsafe {
            imgui::sys::igDockBuilderRemoveNode(root);
            imgui::sys::igDockBuilderAddNode(
                root,
                imgui::sys::ImGuiDockNodeFlags::from_le(
                    imgui::sys::ImGuiDockNodeFlags_DockSpace as i32,
                ),
            );
            imgui::sys::igDockBuilderSetNodeSize(root, imgui::sys::ImVec2::new(size[0], size[1]));

            let mut left_id: imgui::sys::ImGuiID = 0;
            let mut right_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                root,
                imgui::sys::ImGuiDir_Left,
                left_ratio.clamp(0.05, 0.95),
                &mut left_id,
                &mut right_id,
            );

            dock_window(left_window, left_id);
            dock_window(right_window, right_id);

            imgui::sys::igDockBuilderFinish(root);
        }
    }

    fn dock_layout_scene_once(
        &self,
        root_id: &str,
        inspector_window: &str,
        hierarchy_window: &str,
        scene_view_window: &str,
        resource_window: &str,
        preview_window: &str,
        right_ratio: f32,
        bottom_ratio: f32,
        hierarchy_ratio: f32,
        resource_ratio: f32,
    ) {
        {
            let mut built = self.dock_layouts_built.borrow_mut();
            if built.contains(root_id) {
                return;
            }
            built.insert(root_id.to_string());
        }
        let root = dock_string_id(root_id);
        let size = with_frame("dock_layout_scene_once.size", |f| f.ui.io().display_size)
            .unwrap_or([1280.0, 720.0]);
        unsafe {
            imgui::sys::igDockBuilderRemoveNode(root);
            imgui::sys::igDockBuilderAddNode(
                root,
                imgui::sys::ImGuiDockNodeFlags::from_le(
                    imgui::sys::ImGuiDockNodeFlags_DockSpace as i32,
                ),
            );
            imgui::sys::igDockBuilderSetNodeSize(root, imgui::sys::ImVec2::new(size[0], size[1]));

            // 1) Split the inspector off to the right.
            let mut right_id: imgui::sys::ImGuiID = 0;
            let mut left_col: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                root,
                imgui::sys::ImGuiDir_Right,
                right_ratio.clamp(0.05, 0.9),
                &mut right_id,
                &mut left_col,
            );

            // 2) Split the left column into top (scene view) / bottom.
            let mut bottom_id: imgui::sys::ImGuiID = 0;
            let mut top_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                left_col,
                imgui::sys::ImGuiDir_Down,
                bottom_ratio.clamp(0.05, 0.9),
                &mut bottom_id,
                &mut top_id,
            );

            // 3) Split the top into hierarchy (left) / main scene view (right).
            let mut hierarchy_id: imgui::sys::ImGuiID = 0;
            let mut scene_view_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                top_id,
                imgui::sys::ImGuiDir_Left,
                hierarchy_ratio.clamp(0.05, 0.9),
                &mut hierarchy_id,
                &mut scene_view_id,
            );

            // 4) Split the bottom into resource (left) / preview (right).
            let mut resource_id: imgui::sys::ImGuiID = 0;
            let mut preview_id: imgui::sys::ImGuiID = 0;
            imgui::sys::igDockBuilderSplitNode(
                bottom_id,
                imgui::sys::ImGuiDir_Left,
                resource_ratio.clamp(0.05, 0.9),
                &mut resource_id,
                &mut preview_id,
            );

            dock_window(inspector_window, right_id);
            dock_window(hierarchy_window, hierarchy_id);
            dock_window(scene_view_window, scene_view_id);
            dock_window(resource_window, resource_id);
            dock_window(preview_window, preview_id);

            imgui::sys::igDockBuilderFinish(root);
        }
    }

    fn main_menu_bar(&self, body: ComRc<IAction>) {
        with_frame("main_menu_bar", |f| {
            f.ui.main_menu_bar(|| {
                body.invoke();
            });
        });
    }

    fn menu(&self, label: &str, body: ComRc<IAction>) {
        with_frame("menu", |f| {
            // Same rounded-highlight trick as `menu_item`: imgui's
            // `BeginMenu` paints its hover/open highlight via Selectable
            // (rounding hardcoded to 0). Suppress that flat rect by
            // pushing the header colors transparent for the duration of
            // the `begin_menu` call, then render our own rounded
            // background into a draw-list channel positioned behind the
            // label text.
            let (hovered_col, active_col, sel_col, rounding) = unsafe {
                let style = f.ui.style();
                (
                    style.colors[imgui::StyleColor::HeaderHovered as usize],
                    style.colors[imgui::StyleColor::HeaderActive as usize],
                    style.colors[imgui::StyleColor::Header as usize],
                    style.frame_rounding,
                )
            };
            let transparent = [0.0_f32, 0.0, 0.0, 0.0];
            let h_tok =
                f.ui.push_style_color(imgui::StyleColor::HeaderHovered, transparent);
            let ha_tok =
                f.ui.push_style_color(imgui::StyleColor::HeaderActive, transparent);
            let hd_tok =
                f.ui.push_style_color(imgui::StyleColor::Header, transparent);

            // Widen the popup this menu is about to open so its
            // `SpanAvailWidth` items fill a larger area (Blender-style,
            // with the highlight extending past the label). Affects only
            // the child popup window, never the menu-bar entry itself, so
            // top-level *File* / *View* entries keep their natural width.
            // `popup_extra` must outlive the `begin_menu` call below.
            let popup_extra = menu_popup_extra_width().unwrap_or(0.0);
            if popup_extra > 0.0 {
                widen_next_menu_popup(&popup_extra);
            }

            // Acquire the draw list, run `begin_menu` inside a
            // channel-split so we can paint a rounded bg behind the
            // label, then drop the `DrawListMut` *before* invoking the
            // body. imgui-rs guards `get_window_draw_list` with a
            // global single-instance lock; the body may open a nested
            // menu that needs to acquire the same lock for its own
            // rounded highlight, so holding the outer one across the
            // body call would panic.
            let token_opt: Option<imgui::MenuToken<'_>> = {
                let dl = f.ui.get_window_draw_list();
                let mut token: Option<imgui::MenuToken<'_>> = None;
                dl.channels_split(2, |splitter| {
                    splitter.set_current(1); // foreground: label text
                    token = f.ui.begin_menu(label);
                    let hovered = f.ui.is_item_hovered();
                    let held = f.ui.is_item_active();
                    let opened = token.is_some();
                    if hovered || opened {
                        let col = if held && hovered {
                            active_col
                        } else if hovered {
                            hovered_col
                        } else {
                            sel_col
                        };
                        let min = f.ui.item_rect_min();
                        let max = f.ui.item_rect_max();
                        splitter.set_current(0); // background fill
                        dl.add_rect(min, max, col)
                            .rounding(rounding)
                            .filled(true)
                            .build();
                    }
                });
                token
            };

            // Pop the transparent overrides *before* running the body
            // so any nested `menu_item`/`menu` inside the open popup
            // snapshots the real header colors when drawing their own
            // rounded highlights.
            hd_tok.pop();
            ha_tok.pop();
            h_tok.pop();

            if token_opt.is_some() {
                body.invoke();
            }
            // `token_opt` drops here, calling EndMenu.
        });
    }

    fn menu_item(&self, label: &str, selected: bool) -> bool {
        with_frame("menu_item", |f| render_menu_item(f, label, selected, true)).unwrap_or(false)
    }

    fn menu_item_enabled(&self, label: &str, selected: bool, enabled: bool) -> bool {
        with_frame("menu_item_enabled", |f| {
            render_menu_item(f, label, selected, enabled)
        })
        .unwrap_or(false)
    }
}

fn render_menu_item(f: &ImguiFrameState<'_>, label: &str, selected: bool, enabled: bool) -> bool {
    // imgui's Selectable (used by MenuItem) hardcodes rounding=0 in its
    // RenderFrame call. Suppress that fill and paint a rounded background.
    let (hovered_col, active_col, sel_col, rounding) = unsafe {
        let style = f.ui.style();
        (
            style.colors[imgui::StyleColor::HeaderHovered as usize],
            style.colors[imgui::StyleColor::HeaderActive as usize],
            style.colors[imgui::StyleColor::Header as usize],
            style.frame_rounding,
        )
    };
    let transparent = [0.0_f32, 0.0, 0.0, 0.0];
    let h_tok =
        f.ui.push_style_color(imgui::StyleColor::HeaderHovered, transparent);
    let ha_tok =
        f.ui.push_style_color(imgui::StyleColor::HeaderActive, transparent);
    let hd_tok =
        f.ui.push_style_color(imgui::StyleColor::Header, transparent);

    let mut activated = false;
    let dl = f.ui.get_window_draw_list();
    dl.channels_split(2, |splitter| {
        splitter.set_current(1);
        activated =
            f.ui.menu_item_config(label)
                .selected(selected)
                .enabled(enabled)
                .build();

        let hovered = f.ui.is_item_hovered();
        let held = f.ui.is_item_active();
        if enabled && (hovered || selected) {
            let col = if held && hovered {
                active_col
            } else if hovered {
                hovered_col
            } else {
                sel_col
            };
            let min = f.ui.item_rect_min();
            let max = f.ui.item_rect_max();
            splitter.set_current(0);
            dl.add_rect(min, max, col)
                .rounding(rounding)
                .filled(true)
                .build();
        }
    });

    hd_tok.pop();
    ha_tok.pop();
    h_tok.pop();
    activated
}

fn dock_string_id(s: &str) -> imgui::sys::ImGuiID {
    unsafe {
        let p = s.as_ptr() as *const std::os::raw::c_char;
        imgui::sys::igGetID_StrStr(p, p.add(s.len()))
    }
}

fn dock_window(name: &str, node_id: imgui::sys::ImGuiID) {
    if name.is_empty() {
        return;
    }
    let cstr =
        std::ffi::CString::new(name).unwrap_or_else(|_| std::ffi::CString::new("##").unwrap());
    unsafe {
        imgui::sys::igDockBuilderDockWindow(cstr.as_ptr(), node_id);
    }
}

fn map_style_color(slot: i32) -> imgui::StyleColor {
    // Mirror the IDL's documented mapping. Restricted to the slots
    // the title-page port actually needs; out-of-range values fall
    // back to `Text` so a script typo can't take down the renderer.
    match slot {
        0 => imgui::StyleColor::Text,
        2 => imgui::StyleColor::WindowBg,
        21 => imgui::StyleColor::Button,
        22 => imgui::StyleColor::ButtonHovered,
        23 => imgui::StyleColor::ButtonActive,
        _ => imgui::StyleColor::Text,
    }
}

fn map_mouse_button(button: i32) -> imgui::MouseButton {
    match button {
        0 => imgui::MouseButton::Left,
        1 => imgui::MouseButton::Right,
        2 => imgui::MouseButton::Middle,
        3 => imgui::MouseButton::Extra1,
        4 => imgui::MouseButton::Extra2,
        _ => imgui::MouseButton::Left,
    }
}
