//! Reusable retained-UI widget drawing and text-layout helpers.
//!
//! All rendering and measurement goes through [`UiSurface`] so widgets are
//! independent of ImGui internals and directly unit-testable.

use super::surface::{UiSurface, draw_visual};
use super::{UiRect, UiVisual};

pub const PANEL_TEXT_COLOR: [f32; 4] = [0.85, 0.85, 0.85, 1.0];
pub const PANEL_TEXT_HIGHLIGHT_COLOR: [f32; 4] = [1.0, 0.82, 0.16, 1.0];

/// Styling for a retained list box's rows.
#[derive(Clone, Debug, PartialEq)]
pub struct ListBoxStyle {
    pub selected_bg: UiVisual,
    pub hover_bg: UiVisual,
    pub text_color: [f32; 4],
    pub hover_text_color: [f32; 4],
    pub selected_text_color: [f32; 4],
    pub text_pad_x: f32,
}

impl Default for ListBoxStyle {
    fn default() -> Self {
        Self {
            selected_bg: UiVisual::None,
            hover_bg: UiVisual::None,
            text_color: [0.88, 0.88, 0.88, 1.0],
            hover_text_color: [1.0, 0.90, 0.45, 1.0],
            selected_text_color: [1.0, 0.82, 0.16, 1.0],
            text_pad_x: 8.0,
        }
    }
}

pub struct ListBoxRow<'a> {
    pub label: &'a str,
    pub selected: bool,
    pub hovered: bool,
}

pub fn render_list_box<'a>(
    surface: &dyn UiSurface,
    rect: UiRect,
    style: &ListBoxStyle,
    row_height: f32,
    font_size: f32,
    scale: f32,
    rows: impl IntoIterator<Item = ListBoxRow<'a>>,
) {
    let text_size = font_size * scale;
    let pad_x = style.text_pad_x * scale;
    let mut y = rect.y;
    for row in rows {
        if y + row_height > rect.y + rect.height + 0.5 {
            break;
        }
        let row_rect = UiRect {
            x: rect.x,
            y,
            width: rect.width,
            height: row_height,
        };
        if row.selected && !style.selected_bg.is_empty() {
            draw_visual(surface, &style.selected_bg, row_rect);
        } else if row.hovered && !style.hover_bg.is_empty() {
            draw_visual(surface, &style.hover_bg, row_rect);
        }
        let color = if row.selected {
            style.selected_text_color
        } else if row.hovered {
            style.hover_text_color
        } else {
            style.text_color
        };
        let ty = y + (row_height - text_size).max(0.0) * 0.5;
        surface.draw_text(rect.x + pad_x, ty, text_size, 0.0, color, row.label);
        y += row_height;
    }
}

/// Metrics profile for `ScrollText` line wrapping and glyph-by-glyph drawing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollTextMetrics {
    #[default]
    Natural,
    Hinted17,
    Hinted19,
}

pub fn caption_pixel_size(logical_size: f32, dpi_scale: f32) -> f32 {
    let dpi = dpi_scale.max(1.0);
    (logical_size * dpi).round() / dpi
}

pub fn caption_scroll_range(line_count: usize, height: f32, size: f32) -> (usize, usize) {
    let page = (height / size.max(1.0)).floor().max(1.0) as usize;
    (page, line_count.saturating_sub(page))
}

pub fn vertically_centered_caption_geometry(
    rect: UiRect,
    font_size: f32,
    scale: f32,
    dpi_scale: f32,
) -> (UiRect, f32) {
    let dpi = dpi_scale.max(1.0);
    let size = caption_pixel_size(font_size * scale, dpi);
    let inset_pixels = ((rect.height * dpi).floor() - (size * dpi).round()).max(0.0);
    let inset = (inset_pixels * 0.5).floor() / dpi;
    (
        UiRect {
            x: rect.x,
            y: rect.y + inset,
            width: rect.width,
            height: rect.height - inset,
        },
        size,
    )
}

fn hinted_advance(surface: &dyn UiSurface, ch: char, size: f32, metrics: ScrollTextMetrics) -> f32 {
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let raw = surface.text_width(size, s);
    let rounded = raw.round();
    match metrics {
        ScrollTextMetrics::Natural => raw,
        ScrollTextMetrics::Hinted17 => {
            if (size - 17.0).abs() <= 0.5 {
                match ch {
                    ' ' => 7.0,
                    '1' | '7' => 9.0,
                    _ => rounded + 1.0,
                }
            } else {
                rounded + 1.0
            }
        }
        ScrollTextMetrics::Hinted19 => {
            if (size - 19.0).abs() <= 0.5 {
                match ch {
                    'i' => 7.0,
                    'o' => 11.0,
                    _ => rounded + 1.0,
                }
            } else {
                rounded + 1.0
            }
        }
    }
}

pub fn scroll_text_lines(
    surface: &dyn UiSurface,
    text: &str,
    max_width: f32,
    size: f32,
    metrics: ScrollTextMetrics,
) -> Vec<String> {
    let mut lines = Vec::new();
    let max_width = max_width.max(size);
    for raw_line in text.split('\n') {
        let mut current = String::new();
        let mut width = 0.0_f32;
        for ch in raw_line.chars() {
            let adv = hinted_advance(surface, ch, size, metrics);
            if !current.is_empty() && width + adv > max_width {
                lines.push(std::mem::take(&mut current));
                width = 0.0;
            }
            current.push(ch);
            width += adv;
        }
        lines.push(current);
    }
    lines
}

pub fn draw_scroll_text<S: AsRef<str>>(
    surface: &dyn UiSurface,
    rect: UiRect,
    lines: impl IntoIterator<Item = S>,
    size: f32,
    metrics: ScrollTextMetrics,
    centered: bool,
    color: [f32; 4],
) {
    let collected: Vec<String> = lines.into_iter().map(|s| s.as_ref().to_string()).collect();
    surface.clip_rect(rect, &mut || {
        let mut y = rect.y;
        for line in &collected {
            if matches!(metrics, ScrollTextMetrics::Natural) {
                let x = if centered {
                    let w = surface.text_width(size, line);
                    rect.x + (rect.width - w).max(0.0) * 0.5
                } else {
                    rect.x
                };
                surface.draw_text(x, y, size, 0.0, color, line);
            } else {
                let advances: Vec<(char, f32)> = line
                    .chars()
                    .map(|ch| (ch, hinted_advance(surface, ch, size, metrics)))
                    .collect();
                let line_width: f32 = advances.iter().map(|(_, a)| *a).sum();
                let mut x = if centered {
                    rect.x + (rect.width - line_width).max(0.0) * 0.5
                } else {
                    rect.x
                };
                let mut buf = [0u8; 4];
                for (ch, adv) in advances {
                    let s = ch.encode_utf8(&mut buf);
                    surface.draw_text(x, y, size, 0.0, color, s);
                    x += adv;
                }
            }
            y += size;
        }
    });
}

/// Text block styling for clipped multi-line panel text.
#[derive(Clone, Copy, Debug)]
pub struct PanelTextStyle {
    pub font_size: f32,
    pub line_height: f32,
    pub centered: bool,
    pub default_color: [f32; 4],
}

impl Default for PanelTextStyle {
    fn default() -> Self {
        Self {
            font_size: 16.0,
            line_height: 20.0,
            centered: false,
            default_color: PANEL_TEXT_COLOR,
        }
    }
}

pub fn draw_panel_text_lines<'a>(
    surface: &dyn UiSurface,
    rect: UiRect,
    style: PanelTextStyle,
    scale: f32,
    scroll: f32,
    lines: impl IntoIterator<Item = (&'a str, Option<[f32; 4]>)>,
) {
    let size = style.font_size * scale;
    let line_height = style.line_height * scale;
    let items: Vec<(&'a str, [f32; 4])> = lines
        .into_iter()
        .map(|(text, color)| (text, color.unwrap_or(style.default_color)))
        .collect();
    surface.clip_rect(rect, &mut || {
        let mut y = rect.y - scroll;
        for &(line, color) in &items {
            let block_h = if line.is_empty() {
                line_height
            } else {
                let measured = surface.text_height(size, rect.width, line);
                measured.max(line_height)
            };
            if y + block_h >= rect.y && y <= rect.y + rect.height {
                if style.centered {
                    let w = surface.text_width(size, line);
                    let x = rect.x + (rect.width - w).max(0.0) * 0.5;
                    surface.draw_text(x, y, size, 0.0, color, line);
                } else {
                    surface.draw_text(rect.x, y, size, rect.width, color, line);
                }
            }
            y += block_h;
        }
    });
}

/// Draw a prompt with inline `\\Cxxxxxxxx` (ARGB hex) color escapes.
pub fn draw_colored_prompt(surface: &dyn UiSurface, rect: UiRect, text: &str, size: f32) {
    let mut segments: Vec<([f32; 4], String)> = Vec::new();
    let mut color = [1.0, 1.0, 1.0, 1.0];
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(pos) = rest.find("\\C") {
            if pos > 0 {
                segments.push((color, rest[..pos].to_string()));
            }
            let after = &rest[pos + 2..];
            if after.len() >= 8 {
                if let Ok(argb) = u32::from_str_radix(&after[..8], 16) {
                    color = argb_to_rgba(argb);
                    rest = &after[8..];
                    continue;
                }
            }
            segments.push((color, "\\C".to_string()));
            rest = after;
        } else {
            segments.push((color, rest.to_string()));
            break;
        }
    }

    let total_width: f32 = segments
        .iter()
        .map(|(_, s)| surface.text_width(size, s))
        .sum();
    let mut x = rect.x + (rect.width - total_width).max(0.0) * 0.5;
    let y = rect.y + (rect.height - size).max(0.0) * 0.5;
    for (seg_color, seg_text) in segments {
        let w = surface.text_width(size, &seg_text);
        surface.draw_text(x, y, size, 0.0, seg_color, &seg_text);
        x += w;
    }
}

fn argb_to_rgba(argb: u32) -> [f32; 4] {
    let a = ((argb >> 24) & 0xFF) as f32 / 255.0;
    let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
    let b = (argb & 0xFF) as f32 / 255.0;
    [r, g, b, if a == 0.0 { 1.0 } else { a }]
}
