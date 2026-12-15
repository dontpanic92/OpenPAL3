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

pub(crate) struct NativeScRun {
    pub x: f32,
    pub text: String,
    pub color: [f32; 4],
}

fn parse_colour_tag(inner: &str, current: [f32; 4]) -> Option<[f32; 4]> {
    let mut color = [current[0], current[1], current[2], 1.0];
    let mut matched = false;
    for token in inner.split_whitespace().skip(1) {
        let Some((key, raw)) = token.split_once('=') else {
            continue;
        };
        let Ok(val) = raw.trim_matches('"').parse::<f32>() else {
            continue;
        };
        let channel = (val / 255.0).clamp(0.0, 1.0);
        match key.to_ascii_lowercase().as_str() {
            "red" => {
                color[0] = channel;
                matched = true;
            }
            "green" => {
                color[1] = channel;
                matched = true;
            }
            "blue" => {
                color[2] = channel;
                matched = true;
            }
            "alpha" => {
                color[3] = channel;
                matched = true;
            }
            _ => {}
        }
    }
    matched.then_some(color)
}

fn parse_native_sc_chars(text: &str, default_color: [f32; 4]) -> Vec<(char, [f32; 4])> {
    if !text.contains('<') {
        return text
            .chars()
            .filter(|&ch| ch != '\r')
            .map(|ch| (ch, default_color))
            .collect();
    }
    let mut out = Vec::with_capacity(text.len());
    let mut stack = vec![default_color];
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let current = *stack.last().unwrap_or(&default_color);
        if bytes[i] == b'<' {
            if let Some(rel_end) = text[i + 1..].find('>') {
                let inner = text[i + 1..i + 1 + rel_end].trim();
                let lower = inner.to_ascii_lowercase();
                if lower == "br" || lower == "br/" {
                    out.push(('\n', current));
                    i += rel_end + 2;
                    continue;
                }
                if lower.starts_with("colour ") || lower.starts_with("colour\t") {
                    if let Some(next_color) = parse_colour_tag(inner, current) {
                        stack.push(next_color);
                        i += rel_end + 2;
                        continue;
                    }
                }
                if lower == "/colour" {
                    if stack.len() > 1 {
                        stack.pop();
                    }
                    i += rel_end + 2;
                    continue;
                }
                if lower.starts_with("dc")
                    && lower.len() >= 3
                    && lower[2..].chars().all(|c| c.is_ascii_digit())
                {
                    stack.push(default_color);
                    i += rel_end + 2;
                    continue;
                }
                if lower.starts_with("/dc")
                    && lower.len() >= 4
                    && lower[3..].chars().all(|c| c.is_ascii_digit())
                {
                    if stack.len() > 1 {
                        stack.pop();
                    }
                    i += rel_end + 2;
                    continue;
                }
                if lower == "/font" || lower.starts_with("font ") || lower.starts_with("font\t") {
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        if ch != '\r' {
            out.push((ch, current));
        }
        i += ch.len_utf8();
    }
    out
}

pub(crate) fn native_sc_text_runs(
    text: &str,
    width: f32,
    default_color: [f32; 4],
    advance: impl Fn(char) -> f32,
) -> Vec<Vec<NativeScRun>> {
    struct Line {
        chars: Vec<(char, [f32; 4])>,
        reserved_width: f32,
        hard_break: bool,
        suffix: Option<(char, [f32; 4])>,
    }

    // Oiram RichTextFrame's authored sets, not general Unicode line-break classes.
    const LEADING_FORBIDDEN: &str = "，；、～！。\"”？）》…－·’：'」』";
    const TRAILING_FORBIDDEN: &str = "“\"《（「『";
    let chars = parse_native_sc_chars(text, default_color);
    let mut lines = Vec::new();
    let (mut start, mut cursor, mut used) = (0, 0, 0.);
    while cursor < chars.len() {
        let ch = chars[cursor].0;
        if ch == '\n' {
            lines.push(Line {
                chars: chars[start..cursor].to_vec(),
                reserved_width: used,
                hard_break: true,
                suffix: None,
            });
            cursor += 1;
            start = cursor;
            used = 0.;
            continue;
        }
        let step = advance(ch);
        if width > 0. && used + step > width && cursor > start {
            let mut split = cursor;
            // procSplitGlyph repairs twice and reserves the original prefix width.
            for _ in 0..2 {
                if split - start <= 1
                    || !(TRAILING_FORBIDDEN.contains(chars[split - 1].0)
                        || LEADING_FORBIDDEN.contains(chars[split].0))
                {
                    break;
                }
                split -= 1;
            }
            lines.push(Line {
                chars: chars[start..split].to_vec(),
                reserved_width: used,
                hard_break: false,
                suffix: None,
            });
            start = split;
            cursor = split;
            used = 0.;
            continue;
        }
        cursor += 1;
        used += step;
    }
    lines.push(Line {
        chars: chars[start..].to_vec(),
        reserved_width: used,
        hard_break: false,
        suffix: None,
    });
    for index in 1..lines.len() {
        let Some(&(ch, color)) = lines[index].chars.first() else {
            continue;
        };
        if width > 0.
            && !lines[index - 1].hard_break
            && LEADING_FORBIDDEN.contains(ch)
            && lines[index - 1].reserved_width + advance(ch) <= width
        {
            lines[index].chars.remove(0);
            lines[index - 1].suffix = Some((ch, color));
        }
    }
    lines
        .into_iter()
        .map(|line| {
            let count = line.chars.len();
            let measured: f32 = line.chars.iter().map(|&(ch, _)| advance(ch)).sum();
            // StableWidthText distributes surplus after every character, not just spaces.
            let extra = (line.reserved_width - measured).max(0.) / count.max(1) as f32;
            let mut runs = if extra > 0. {
                let mut x = 0.;
                line.chars
                    .into_iter()
                    .map(|(ch, color)| {
                        let run = NativeScRun {
                            x,
                            text: ch.to_string(),
                            color,
                        };
                        x += advance(ch) + extra;
                        run
                    })
                    .collect()
            } else if line.chars.is_empty() {
                vec![NativeScRun {
                    x: 0.,
                    text: String::new(),
                    color: default_color,
                }]
            } else {
                let mut grouped: Vec<NativeScRun> = Vec::new();
                let mut x = 0.;
                for (ch, color) in line.chars {
                    if let Some(last) = grouped.last_mut().filter(|run| run.color == color) {
                        last.text.push(ch);
                    } else {
                        grouped.push(NativeScRun {
                            x,
                            text: ch.to_string(),
                            color,
                        });
                    }
                    x += advance(ch);
                }
                grouped
            };
            if let Some((ch, color)) = line.suffix {
                runs.push(NativeScRun {
                    x: line.reserved_width,
                    text: ch.to_string(),
                    color,
                });
            }
            runs
        })
        .collect()
}

pub(crate) fn native_pixel_alignment(value: f32, dpi_scale: f32) -> f32 {
    let scale = if dpi_scale.is_finite() && dpi_scale > 0. {
        dpi_scale
    } else {
        1.
    };
    (value * scale + 0.5).trunc() / scale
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
