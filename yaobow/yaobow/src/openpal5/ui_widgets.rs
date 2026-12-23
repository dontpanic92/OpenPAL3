//! Generic OIRAMLOOK UI widget helpers (pointer hit-testing, button state
//! selection, text measurement/wrapping, and panel text drawing) shared across
//! PAL5 / PAL5Q menus and in-game overlays.

use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance::radiance::UiManager;

use crate::openpal5::ui_xml::{PictureStates, Rect};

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

    pub fn picture(
        &self,
        pictures: PictureStates,
        enabled: bool,
        hovered: bool,
        target: T,
    ) -> u32 {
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
