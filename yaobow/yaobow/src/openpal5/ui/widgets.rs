//! Generic OIRAMLOOK UI widgets: pointer hit-testing, scrollbars, AskBox
//! confirmation dialogs, ListBox rows, and text measurement/drawing.

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance::radiance::UiManager;

use super::UiCanvas;
use super::xml::{ListBoxStyle, PictureStates, Rect, Scrollbar};

pub struct Pointer<T> {
    pub x: f32,
    pub y: f32,
    pub clicked: bool,
    pub down: bool,
    pub pressed: Option<T>,
    pub activated: Option<(T, u32)>,
}

impl<T: Copy + PartialEq> Pointer<T> {
    pub fn new(ui: &ComRc<IUiHost>, pressed: Option<T>) -> Self {
        Self {
            x: ui.mouse_pos_x(),
            y: ui.mouse_pos_y(),
            clicked: ui.mouse_clicked(0),
            down: ui.mouse_down(0),
            pressed,
            activated: None,
        }
    }

    pub fn inert() -> Self {
        Self {
            x: f32::NEG_INFINITY,
            y: f32::NEG_INFINITY,
            clicked: false,
            down: false,
            pressed: None,
            activated: None,
        }
    }

    pub fn over(&self, rect: Rect) -> bool {
        rect.contains(self.x, self.y)
    }

    pub fn press(&mut self, rect: Rect, target: T, enabled: bool) -> bool {
        let hovered = enabled && self.over(rect);
        if hovered && self.clicked {
            self.pressed = Some(target);
        }
        hovered
    }

    pub fn button(&mut self, rect: Rect, target: T, enabled: bool, sound: u32) -> bool {
        let hovered = self.press(rect, target, enabled);
        if hovered && !self.down && self.pressed == Some(target) {
            self.activated = Some((target, sound));
        }
        hovered
    }

    pub fn picture(&self, pictures: PictureStates, enabled: bool, hovered: bool, target: T) -> u32 {
        if !enabled {
            pictures.disabled
        } else if hovered && self.down && self.pressed == Some(target) {
            pictures.down
        } else if hovered {
            pictures.hover
        } else {
            pictures.normal
        }
    }
}

/// Identifies the interactive parts of a generic OIRAMLOOK scrollbar.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ScrollTarget {
    Thumb,
    Step(i32),
    Page(i32),
}

/// Reusable state for any vertical OIRAMLOOK scrollbar.
#[derive(Clone, Default)]
pub struct ScrollState {
    pub scroll: f32,
    pub repeat_timer: f32,
    pub thumb_grab: f32,
    pub thumb_start: (f32, f32),
}

impl ScrollState {
    pub fn scroll_control<T: Copy + PartialEq>(
        &mut self,
        pointer: &mut Pointer<T>,
        rect: Rect,
        target: T,
        is_step: bool,
        is_page: bool,
        enabled: bool,
        sound: u32,
        repeat_delta: Option<f32>,
    ) -> (bool, bool) {
        let Some(delta) = repeat_delta else {
            let hovered = pointer.button(rect, target, enabled, sound);
            let step = pointer
                .activated
                .is_some_and(|(active, _)| active == target);
            return (hovered, step);
        };
        let hovered = pointer.press(rect, target, enabled);
        if !enabled || !pointer.down || pointer.pressed != Some(target) {
            return (hovered, false);
        }
        if pointer.clicked {
            self.repeat_timer = 0.3;
            if is_step {
                pointer.activated = Some((target, sound));
            }
            return (hovered, true);
        }
        if is_page && !hovered {
            return (hovered, false);
        }
        self.repeat_timer -= delta;
        if self.repeat_timer > 0.0 {
            return (hovered, false);
        }
        // Keep the 100 ms cadence without replaying missed steps after a stall.
        self.repeat_timer = 0.1 - (-self.repeat_timer).rem_euclid(0.1);
        (hovered, true)
    }
}

pub fn scrollbar_picture<T: Copy + PartialEq>(
    pointer: &Pointer<T>,
    pictures: PictureStates,
    enabled: bool,
    hovered: bool,
    target: T,
    is_scrollbar_pressed: bool,
    prequel: bool,
) -> u32 {
    let hovered = if prequel && pointer.down && is_scrollbar_pressed {
        pointer.pressed == Some(target)
    } else {
        hovered
    };
    pointer.picture(pictures, enabled, hovered, target)
}

#[allow(clippy::too_many_arguments)]
pub fn render_scrollbar<T: Copy + PartialEq>(
    canvas: &UiCanvas,
    rect: Rect,
    bar: Scrollbar,
    scale: f32,
    state: &mut ScrollState,
    pointer: &mut Pointer<T>,
    max: f32,
    [step, page]: [f32; 2],
    sound: u32,
    map_target: impl Fn(ScrollTarget) -> T,
    is_scrollbar_target: impl Fn(T) -> bool,
) {
    let end = bar.end_size * scale;
    let thumb_size = bar.thumb_size * scale;
    let travel = (rect.height - 2.0 * end - thumb_size).max(0.0);
    let start = rect.y + end;
    let thumb_y = |scroll| {
        if max > 0.0 {
            start + scroll / max * travel
        } else {
            start
        }
    };
    let thumb = Rect {
        y: thumb_y(state.scroll),
        height: thumb_size,
        ..rect
    };
    let up = Rect {
        height: end,
        ..rect
    };
    let down = Rect {
        y: rect.y + rect.height - end,
        ..up
    };
    let enabled = max > 0.0 && travel > 0.0;
    let repeat_delta = canvas.sound_on_press.then(|| canvas.delta_time());
    let thumb_sound = if repeat_delta.is_some() { sound } else { 0 };
    let thumb_target = map_target(ScrollTarget::Thumb);
    let hovered = canvas.button(pointer, thumb, thumb_target, enabled, thumb_sound);
    if hovered && pointer.clicked {
        state.thumb_grab = pointer.y - thumb.y;
        state.thumb_start = (pointer.y, state.scroll);
    }
    if enabled && pointer.down && pointer.pressed == Some(thumb_target) {
        state.scroll = if repeat_delta.is_some() {
            let (grab_y, first_row) = state.thumb_start;
            let rows = f64::from(pointer.y - grab_y) * f64::from(max) / f64::from(travel);
            (f64::from(first_row) + rows)
                .ceil()
                .clamp(0.0, f64::from(max)) as f32
        } else {
            ((pointer.y - start - state.thumb_grab) / travel).clamp(0.0, 1.0) * max
        };
    }
    let scrollbar_pressed = pointer.pressed.is_some_and(&is_scrollbar_target);
    for (direction, rect, pictures) in [(-1, up, bar.up), (1, down, bar.down)] {
        let target = map_target(ScrollTarget::Step(direction));
        let (hovered, moved) = state.scroll_control(
            pointer,
            rect,
            target,
            true,
            false,
            enabled,
            sound,
            repeat_delta,
        );
        if moved {
            state.scroll = (state.scroll + direction as f32 * step).clamp(0.0, max);
        }
        canvas.draw_sprite(
            scrollbar_picture(
                pointer,
                pictures,
                enabled,
                hovered,
                target,
                scrollbar_pressed,
                repeat_delta.is_some(),
            ),
            rect,
        );
    }
    for (direction, top, bottom) in [(-1, start, thumb.y), (1, thumb.y + thumb.height, down.y)] {
        let target = map_target(ScrollTarget::Page(direction));
        let (_, moved) = state.scroll_control(
            pointer,
            Rect {
                y: top,
                height: bottom - top,
                ..rect
            },
            target,
            false,
            true,
            enabled,
            sound,
            repeat_delta,
        );
        if moved {
            state.scroll = (state.scroll + direction as f32 * page).clamp(0.0, max);
        }
    }
    canvas.draw_sprite(
        scrollbar_picture(
            pointer,
            bar.thumb,
            enabled,
            hovered,
            thumb_target,
            scrollbar_pressed,
            repeat_delta.is_some(),
        ),
        if repeat_delta.is_some() {
            Rect {
                y: thumb_y(state.scroll),
                ..thumb
            }
        } else {
            thumb
        },
    );
}

/// Draws centered OIRAMLOOK prompt text containing `\1\2cRRGGBB|...` color tags.
pub fn draw_colored_prompt(canvas: &UiCanvas, rect: Rect, text: &str, size: f32) {
    let raw = canvas.manager.ui();
    let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
    let mut parts = text.split("\\1\\2c");
    let first = parts.next().unwrap_or_default();
    let runs = std::iter::once((first, [1.0; 4])).chain(parts.filter_map(|part| {
        let (rgb, text) = part.split_once('|')?;
        let [_, r, g, b] = u32::from_str_radix(rgb, 16).ok()?.to_be_bytes();
        Some((
            text,
            [r.into(), g.into(), b.into(), 255.0].map(|c| c / 255.0),
        ))
    }));
    let width = |text| text_bounds(text, size, 0.0).x;
    let total_width: f32 = runs.clone().map(|(text, _)| width(text)).sum();
    let mut x = rect.x + (rect.width - total_width) * 0.5;
    let y = rect.y + (rect.height - size) * 0.5;
    for (text, color) in runs {
        let run_width = width(text);
        canvas.draw_text(
            Rect {
                x,
                y,
                width: rect.x + rect.width - x,
                height: size,
            },
            text,
            size,
            false,
            0.0,
            Some(color),
        );
        x += run_width;
    }
}

/// A single row rendered inside a generic OIRAMLOOK `ListBox`.
pub struct ListBoxRow<'a> {
    pub label: &'a str,
    pub selected: bool,
    pub hovered: bool,
}

/// Renders a generic OIRAMLOOK `ListBox` control (row highlight sprite + hover/normal text).
pub fn render_list_box<'a>(
    canvas: &UiCanvas,
    rect: Rect,
    style: ListBoxStyle,
    row_height: f32,
    text_size: f32,
    scale: f32,
    rows: impl IntoIterator<Item = ListBoxRow<'a>>,
) {
    for (row_index, item) in rows.into_iter().enumerate() {
        let row = Rect {
            y: rect.y + row_height * row_index as f32,
            height: row_height,
            ..rect
        };
        let highlighted = item.hovered || item.selected;
        if highlighted {
            canvas.draw_sprite(
                style.highlight,
                Rect {
                    y: row.y + 2.0 * scale,
                    height: row.height - 8.0 * scale,
                    ..row
                },
            );
        }
        canvas.draw_text(
            Rect {
                x: row.x + 12.0 * scale,
                y: row.y + 18.0 * scale,
                width: row.width - 12.0 * scale,
                height: row.height - 18.0 * scale,
            },
            item.label,
            text_size * scale,
            false,
            0.0,
            Some(if highlighted {
                style.hover_color
            } else {
                style.color
            }),
        );
    }
}

pub fn caption_pixel_size(size: f32, dpi: f32) -> f32 {
    // cEdit uses an integer raster size for both glyphs and row placement.
    (size * dpi).floor().max(1.0) / dpi
}

pub fn caption_scroll_range(row_count: usize, height: f32, row_step: f32) -> (usize, usize) {
    let page = (height / row_step) as usize;
    (page, row_count.saturating_sub(page))
}

pub fn wrap_caption(text: &str, width: f32, advance: impl Fn(char) -> f32) -> Vec<&str> {
    let mut rows = Vec::new();
    for paragraph in text.split('\n') {
        let mut start = 0;
        let mut used = 0.0;
        for (index, ch) in paragraph.char_indices() {
            let step = advance(ch);
            if index != start && used + step > width {
                rows.push(&paragraph[start..index]);
                start = index;
                used = 0.0;
            }
            used += step;
        }
        rows.push(&paragraph[start..]);
    }
    rows
}

pub fn text_bounds(text: &str, size: f32, wrap: f32) -> imgui::sys::ImVec2 {
    let mut bounds = imgui::sys::ImVec2::default();
    unsafe {
        imgui::sys::ImFont_CalcTextSizeA(
            &mut bounds,
            imgui::sys::igGetFont(),
            size,
            f32::MAX,
            wrap,
            text.as_ptr().cast(),
            text.as_ptr().add(text.len()).cast(),
            std::ptr::null_mut(),
        );
    }
    bounds
}

pub fn panel_text_height(ui: &UiManager, lines: &[&str], width: f32, size: f32) -> f32 {
    let raw = ui.ui();
    let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
    lines
        .iter()
        .map(|line| text_bounds(line, size, width).y.max(size))
        .sum()
}

pub fn draw_panel_text(
    ui: &UiManager,
    rect: Rect,
    text: &str,
    size: f32,
    centered: bool,
    scroll: f32,
    color: Option<[f32; 4]>,
) {
    draw_panel_text_lines(
        ui,
        rect,
        text.split('\n'),
        size,
        centered,
        scroll,
        color,
        rect.width,
    );
}

pub fn draw_panel_text_lines<'a>(
    ui: &UiManager,
    rect: Rect,
    lines: impl IntoIterator<Item = &'a str>,
    size: f32,
    centered: bool,
    scroll: f32,
    color: Option<[f32; 4]>,
    wrap_width: f32,
) {
    let raw = ui.ui();
    let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
    let dpi = ui.dpi_scale();
    let clip = imgui::sys::ImVec4 {
        x: rect.x * dpi,
        y: rect.y * dpi,
        z: (rect.x + rect.width) * dpi,
        w: (rect.y + rect.height) * dpi,
    };
    let [r, g, b, a] = color.unwrap_or([0.03, 0.03, 0.03, 1.0]);
    let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits();
    let mut y = rect.y - scroll;
    for line in lines {
        if y >= rect.y + rect.height {
            break;
        }
        let bounds = text_bounds(line, size, wrap_width);
        let height = bounds.y.max(size);
        if !line.is_empty() && y + height > rect.y {
            let x = if centered {
                rect.x + ((rect.width - bounds.x) * 0.5).max(0.0)
            } else {
                rect.x
            };
            unsafe {
                imgui::sys::ImDrawList_AddText_FontPtr(
                    imgui::sys::igGetBackgroundDrawList_Nil(),
                    imgui::sys::igGetFont(),
                    size * dpi,
                    imgui::sys::ImVec2 {
                        x: x * dpi,
                        y: y * dpi,
                    },
                    color,
                    line.as_ptr().cast(),
                    line.as_ptr().add(line.len()).cast(),
                    wrap_width * dpi,
                    &clip,
                );
            }
        }
        y += height;
    }
}

/// Optional retail hinted-metric profiles for PAL5Q `cEdit` scrolled text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollTextMetrics {
    #[default]
    Default,
    /// PAL5Q History panel 17px raster metrics.
    Hinted17,
    /// PAL5Q Info panel 19px raster metrics.
    Hinted19,
}

fn uses_measured_history_metrics(size: f32, metrics: ScrollTextMetrics) -> bool {
    metrics == ScrollTextMetrics::Hinted17
        && size.round() == 17.0
        && radiance::imgui::native_game_font().is_some()
}

fn caption_wrap_width(width: f32, size: f32, metrics: ScrollTextMetrics) -> f32 {
    if uses_measured_history_metrics(size, metrics) {
        // The 720p retail control wraps at 532 px instead of the scaled 531.2 px.
        width.ceil()
    } else {
        width
    }
}

fn caption_advances(
    font: *mut imgui::sys::ImFont,
    size: f32,
    metrics: ScrollTextMetrics,
) -> impl Fn(char) -> f32 {
    let scale = size / unsafe { (*font).FontSize };
    let hinted_info = metrics == ScrollTextMetrics::Hinted19
        && size.round() == 19.0
        && radiance::imgui::native_game_font().is_some();
    let hinted_history = uses_measured_history_metrics(size, metrics);
    move |ch| {
        if hinted_history {
            match ch {
                ' ' => return 7.0,
                '1' | '7' => return 9.0,
                _ => {}
            }
        }
        if hinted_info {
            // Retail Info's 19 px advances, including tracking, at the differing breaks.
            match ch {
                'i' => return 7.0,
                'o' => return 11.0,
                _ => {}
            }
        }
        let atlas_advance = unsafe { imgui::sys::ImFont_GetCharAdvance(font, ch.into()) };
        // Approximate the original hinted advance, then apply its one-pixel tracking.
        (atlas_advance * scale).round() + 1.0
    }
}

pub fn prequel_caption_lines<'a>(
    ui: &UiManager,
    text: &'a str,
    width: f32,
    size: f32,
    metrics: ScrollTextMetrics,
) -> Vec<&'a str> {
    let raw = ui.ui();
    let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
    let font = unsafe { imgui::sys::igGetFont() };
    let dpi = ui.dpi_scale();
    let size = size * dpi;
    let advance = caption_advances(font, size, metrics);
    wrap_caption(
        text,
        caption_wrap_width(width * dpi, size, metrics),
        advance,
    )
}

pub fn draw_prequel_caption<'a>(
    ui: &UiManager,
    rect: Rect,
    lines: impl Iterator<Item = &'a str>,
    size: f32,
    metrics: ScrollTextMetrics,
    centered: bool,
    color: Option<[f32; 4]>,
) {
    let raw = ui.ui();
    let _font = radiance::imgui::native_game_font().map(|(id, _)| raw.push_font(id));
    let font = unsafe { imgui::sys::igGetFont() };
    let dpi = ui.dpi_scale();
    let size = size * dpi;
    let advance = caption_advances(font, size, metrics);
    let x = rect.x * dpi;
    let clip = imgui::sys::ImVec4 {
        x,
        y: rect.y * dpi,
        z: x + caption_wrap_width(rect.width * dpi, size, metrics),
        w: (rect.y + rect.height) * dpi,
    };
    let [r, g, b, a] = color.unwrap_or([0.03, 0.03, 0.03, 1.0]);
    let color = imgui::ImColor32::from_rgba_f32s(r, g, b, a).to_bits();
    let draw = unsafe { imgui::sys::igGetBackgroundDrawList_Nil() };
    for (row, line) in lines.enumerate() {
        let y = clip.y + row as f32 * size;
        let mut x = clip.x;
        if centered {
            let width: f32 = line.chars().map(&advance).sum();
            x += ((clip.z - clip.x - width) * 0.5).max(0.0);
        }
        for (start, ch) in line.char_indices() {
            if !ch.is_whitespace() {
                unsafe {
                    imgui::sys::ImDrawList_AddText_FontPtr(
                        draw,
                        font,
                        size,
                        imgui::sys::ImVec2 { x, y },
                        color,
                        line.as_ptr().add(start).cast(),
                        line.as_ptr().add(start + ch.len_utf8()).cast(),
                        0.0,
                        &clip,
                    );
                }
            }
            x += advance(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TestTarget {
        ScrollBy(i32),
        ScrollPage(i32),
        ScrollThumb,
    }

    #[test]
    fn prequel_scrollbar_keeps_pressed_art_until_capture_is_released() {
        let art = PictureStates {
            normal: 1,
            hover: 2,
            down: 3,
            disabled: 4,
        };
        let arrow = TestTarget::ScrollBy(1);
        let thumb = TestTarget::ScrollThumb;
        let mut pointer = Pointer {
            x: 0.0,
            y: 0.0,
            clicked: false,
            down: true,
            pressed: Some(thumb),
            activated: None,
        };
        assert_eq!(
            scrollbar_picture(&pointer, art, true, false, thumb, true, true),
            art.down
        );
        assert_eq!(
            scrollbar_picture(&pointer, art, true, true, arrow, true, true),
            art.normal
        );
        assert_eq!(
            scrollbar_picture(&pointer, art, true, true, arrow, true, false),
            art.hover
        );
        pointer.pressed = Some(arrow);
        assert_eq!(
            scrollbar_picture(&pointer, art, true, false, arrow, true, true),
            art.down
        );
        pointer.down = false;
        assert_eq!(
            scrollbar_picture(&pointer, art, true, true, thumb, true, true),
            art.hover
        );
    }

    #[test]
    fn prequel_scroll_arrow_steps_on_press_and_repeats_until_release() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 20.0,
            height: 20.0,
        };
        let target = TestTarget::ScrollBy(1);
        let mut state = ScrollState::default();
        let mut pointer = Pointer {
            x: 10.0,
            y: 10.0,
            clicked: true,
            down: true,
            pressed: None,
            activated: None,
        };
        let mut update = |pointer: &mut Pointer<TestTarget>, delta| {
            state.scroll_control(pointer, rect, target, true, false, true, 1210, Some(delta))
        };
        assert_eq!(update(&mut pointer, 0.016), (true, true));
        assert!(matches!(
            pointer.activated.take(),
            Some((TestTarget::ScrollBy(1), 1210))
        ));
        pointer.clicked = false;
        pointer.x = 40.0;
        assert_eq!(update(&mut pointer, 0.29), (false, false));
        assert_eq!(update(&mut pointer, 0.02), (false, true));
        assert_eq!(update(&mut pointer, 0.08), (false, false));
        assert_eq!(update(&mut pointer, 0.02), (false, true));
        assert!(pointer.activated.is_none());
        pointer.down = false;
        pointer.x = 10.0;
        assert_eq!(update(&mut pointer, 0.2), (true, false));
        assert!(pointer.activated.is_none());
    }

    #[test]
    fn prequel_track_stops_paging_when_the_thumb_reaches_the_pointer() {
        let mut track_below_thumb = Rect {
            x: 0.0,
            y: 30.0,
            width: 20.0,
            height: 100.0,
        };
        let target = TestTarget::ScrollPage(1);
        let mut state = ScrollState::default();
        let mut pointer = Pointer {
            x: 10.0,
            y: 45.0,
            clicked: true,
            down: true,
            pressed: None,
            activated: None,
        };
        assert_eq!(
            state.scroll_control(
                &mut pointer,
                track_below_thumb,
                target,
                false,
                true,
                true,
                1210,
                Some(0.016)
            ),
            (true, true)
        );
        assert!(pointer.activated.is_none(), "bare track presses are silent");
        pointer.clicked = false;
        assert_eq!(
            state.scroll_control(
                &mut pointer,
                track_below_thumb,
                target,
                false,
                true,
                true,
                0,
                Some(0.32)
            ),
            (true, true)
        );
        track_below_thumb.y = 50.0;
        assert_eq!(
            state.scroll_control(
                &mut pointer,
                track_below_thumb,
                target,
                false,
                true,
                true,
                0,
                Some(0.5)
            ),
            (false, false)
        );
        assert!(pointer.activated.is_none());
    }

    #[test]
    fn prequel_caption_scroll_ends_at_the_start_of_the_last_page() {
        let history = caption_pixel_size(22.0 * 720.0 / 900.0, 1.0);
        let info = caption_pixel_size(24.0 * 720.0 / 900.0, 1.0);
        assert_eq!((history, info), (17.0, 19.0));
        assert_eq!(caption_scroll_range(35, 230.0, history), (13, 22));
        assert_eq!(caption_scroll_range(369, 230.0, info), (12, 357));
        assert_eq!(caption_scroll_range(2, 230.0, info), (12, 0));
        assert_eq!(caption_scroll_range(35, 221.0, history), (13, 22));
        assert_eq!(caption_scroll_range(35, 220.0, history), (12, 23));
        assert_eq!(caption_scroll_range(35, 16.0, history), (0, 35));
    }

    #[test]
    fn prequel_caption_wrap_preserves_paragraph_indent_and_blank_lines() {
        assert_eq!(
            wrap_caption("  仙剑传奇\n\n  仙剑", 5.0, |ch| if ch == ' ' {
                1.0
            } else {
                2.0
            }),
            ["  仙", "剑传", "奇", "", "  仙", "剑"]
        );
    }

    #[test]
    fn button_release_survives_other_controls_without_activating_them() {
        let first = Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        let second = Rect { x: 20.0, ..first };
        let mut pointer = Pointer {
            x: 25.0,
            y: 5.0,
            clicked: true,
            down: true,
            pressed: None,
            activated: None,
        };
        pointer.button(second, 6usize, true, 1001);
        pointer.clicked = false;
        pointer.down = false;
        pointer.button(first, 0usize, true, 1001);
        assert!(pointer.activated.is_none());
        pointer.button(second, 6usize, true, 1001);
        assert_eq!(pointer.activated, Some((6usize, 1001)));

        pointer.activated = None;
        pointer.x = 5.0;
        pointer.button(first, 0usize, true, 1001);
        pointer.button(second, 6usize, true, 1001);
        assert!(pointer.activated.is_none());
    }
}
