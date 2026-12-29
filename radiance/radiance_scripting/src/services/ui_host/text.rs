use std::collections::HashMap;

use super::frame::ImguiFrameState;

pub(crate) fn native_text_lines(
    text: &str,
    width: f32,
    advance: impl Fn(char) -> f32,
) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut used = 0.;
    for ch in text.chars().filter(|&ch| ch != '\r') {
        if ch == '\n' {
            lines.push(String::new());
            used = 0.;
            continue;
        }
        let step = advance(ch);
        if width > 0. && used + step > width && !lines.last().unwrap().is_empty() {
            lines.push(String::new());
            used = 0.;
        }
        lines.last_mut().unwrap().push(ch);
        used += step;
    }
    lines
}

/// One positioned, colored text run produced by a [`RichTextFormatter`].
#[derive(Debug, Clone, PartialEq)]
pub struct RichTextRun {
    pub x: f32,
    pub text: String,
    pub color: [f32; 4],
}

/// Pluggable text-layout and pixel-alignment policy used by both live
/// [`super::ImguiUiHost`] and [`crate::services::ui_host_recording::RecordingUiHost`].
///
/// The engine ships [`DefaultRichTextFormatter`] (plain line-wrapping and
/// standard nearest-pixel rounding). Game-specific markup languages and
/// legacy UI pixel-alignment rules (such as PAL4's Oiram `RichTextFrame`
/// tags and CEGUI half-up truncation) plug in from game crates.
pub trait RichTextFormatter {
    fn layout_runs(
        &self,
        text: &str,
        width: f32,
        default_color: [f32; 4],
        advance: &dyn Fn(char) -> f32,
    ) -> Vec<Vec<RichTextRun>>;

    fn align_pixel(&self, value: f32, dpi_scale: f32) -> f32 {
        let scale = if dpi_scale.is_finite() && dpi_scale > 0. {
            dpi_scale
        } else {
            1.
        };
        (value * scale).round() / scale
    }
}

/// Default plain-text formatter: wraps lines by character advance without
/// interpreting game-specific markup tags or forbidden-punctuation rules.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultRichTextFormatter;

impl RichTextFormatter for DefaultRichTextFormatter {
    fn layout_runs(
        &self,
        text: &str,
        width: f32,
        default_color: [f32; 4],
        advance: &dyn Fn(char) -> f32,
    ) -> Vec<Vec<RichTextRun>> {
        native_text_lines(text, width, advance)
            .into_iter()
            .map(|line| {
                vec![RichTextRun {
                    x: 0.,
                    text: line,
                    color: default_color,
                }]
            })
            .collect()
    }
}

pub(crate) fn spaced_text_height(lines: usize, line_height: f32, line_space: f32) -> f32 {
    if lines == 0 {
        0.
    } else {
        line_height + (lines - 1) as f32 * (line_height + line_space)
    }
}

pub(super) fn native_text_font(
    ui: &imgui::Ui,
    font_idx: i32,
    size: f32,
) -> (imgui::FontId, f32, f32) {
    let native = usize::try_from(font_idx)
        .ok()
        .and_then(radiance::imgui::native_game_font_at);
    let font = native.map(|(id, _, _, _)| id).unwrap_or_else(|| {
        radiance::imgui::game_font(radiance::imgui::GameFontSize::LARGE)
            .unwrap_or_else(|| ui.fonts().fonts()[0])
    });
    (
        font,
        native.map_or(size, |(_, span, em, _)| span * size / em),
        native.map_or(size, |(_, _, em, height)| height * size / em),
    )
}

/// copied in once (via `set_text_buffer`) and the per-line byte ranges
/// are precomputed, so each `show_text_buffer` frame only pays for the
/// lines a clipper scrolls into view.
pub(super) struct TextBuffer {
    pub(super) content: String,
    /// `(start, end)` byte offsets per line; `end` excludes the trailing
    /// `\r`/`\n`. Indexed by line number for O(1) clipper lookups.
    pub(super) line_ranges: Vec<(u32, u32)>,
    /// Monotonic stamp of the last `set`/`show`, used to evict the
    /// least-recently-shown buffer when the registry is full.
    pub(super) last_shown: u64,
}

/// Keyed registry of read-only text buffers for `set_text_buffer` /
/// `show_text_buffer`. Bounded by `TEXT_BUFFER_CAP`; the least-recently
/// shown buffer is evicted when a new key is inserted at capacity, so
/// closed content tabs do not accumulate.
#[derive(Default)]
pub(super) struct TextBufferRegistry {
    pub(super) buffers: HashMap<i32, TextBuffer>,
    pub(super) tick: u64,
}

/// Upper bound on simultaneously-registered text buffers. A handful of
/// content tabs are open at once in practice; this is generous headroom.
pub(super) const TEXT_BUFFER_CAP: usize = 64;

/// Split `content` into per-line `(start, end)` byte ranges, dropping the
/// trailing `\r` of any CRLF pair so it does not render as a stray glyph.
/// Mirrors `str::split('\n')` (a trailing newline yields a final empty
/// line). This is O(content length) and is the work we cache so it runs
/// only when a buffer's text changes, never per frame.
pub(super) fn compute_line_ranges(content: &str, out: &mut Vec<(u32, u32)>) {
    out.clear();
    let bytes = content.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let mut end = i;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            out.push((start as u32, end as u32));
            start = i + 1;
        }
    }
    let mut end = bytes.len();
    if end > start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    out.push((start as u32, end as u32));
}

/// Render `content` as a read-only, scrollable line viewer inside a child
/// window, submitting only the lines an `ImGuiListClipper` scrolls into
/// view. `ranges` are the precomputed per-line byte offsets.
pub(super) fn render_clipped_lines(
    f: &ImguiFrameState<'_>,
    id: &str,
    w: f32,
    h: f32,
    content: &str,
    ranges: &[(u32, u32)],
) {
    f.ui.child_window(id)
        .size([w, h])
        .flags(imgui::WindowFlags::HORIZONTAL_SCROLLBAR)
        .build(|| {
            let clipper = imgui::ListClipper::new(ranges.len() as i32);
            let tok = clipper.begin(f.ui);
            for row in tok.iter() {
                let (s, e) = ranges[row as usize];
                f.ui.text(&content[s as usize..e as usize]);
            }
        });
}
