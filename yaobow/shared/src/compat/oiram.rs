//! Oiram `RichTextFrame` / CEGUI UI text layout and pixel-alignment policy
//! used by PAL4's native UI screens.
//!
//! Plugged into both live [`radiance_scripting::ImguiUiHost`] and
//! [`radiance_scripting::services::ui_host_recording::RecordingUiHost`] via
//! [`RichTextFormatter`] so live and recorded output share a single
//! implementation.

use radiance_scripting::{RichTextFormatter, RichTextRun};

/// Oiram `RichTextFrame` tag parser, forbidden-punctuation line wrapper,
/// `StableWidthText` surplus distributor, and CEGUI half-up pixel rounder.
#[derive(Debug, Default, Clone, Copy)]
pub struct OiramRichTextFormatter;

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

fn parse_oiram_chars(text: &str, default_color: [f32; 4]) -> Vec<(char, [f32; 4])> {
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

impl RichTextFormatter for OiramRichTextFormatter {
    fn layout_runs(
        &self,
        text: &str,
        width: f32,
        default_color: [f32; 4],
        advance: &dyn Fn(char) -> f32,
    ) -> Vec<Vec<RichTextRun>> {
        struct Line {
            chars: Vec<(char, [f32; 4])>,
            reserved_width: f32,
            hard_break: bool,
            suffix: Option<(char, [f32; 4])>,
        }

        // Oiram RichTextFrame's authored sets, not general Unicode line-break classes.
        const LEADING_FORBIDDEN: &str = "，；、～！。\"”？）》…－·’：'」』";
        const TRAILING_FORBIDDEN: &str = "“\"《（「『";
        let chars = parse_oiram_chars(text, default_color);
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
                            let run = RichTextRun {
                                x,
                                text: ch.to_string(),
                                color,
                            };
                            x += advance(ch) + extra;
                            run
                        })
                        .collect()
                } else if line.chars.is_empty() {
                    vec![RichTextRun {
                        x: 0.,
                        text: String::new(),
                        color: default_color,
                    }]
                } else {
                    let mut grouped: Vec<RichTextRun> = Vec::new();
                    let mut x = 0.;
                    for (ch, color) in line.chars {
                        if let Some(last) = grouped.last_mut().filter(|run| run.color == color) {
                            last.text.push(ch);
                        } else {
                            grouped.push(RichTextRun {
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
                    runs.push(RichTextRun {
                        x: line.reserved_width,
                        text: ch.to_string(),
                        color,
                    });
                }
                runs
            })
            .collect()
    }

    fn align_pixel(&self, value: f32, dpi_scale: f32) -> f32 {
        let scale = if dpi_scale.is_finite() && dpi_scale > 0. {
            dpi_scale
        } else {
            1.
        };
        (value * scale + 0.5).trunc() / scale
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use radiance_scripting::services::ui_host::{ImguiFrameState, with_imgui_frame};
    use radiance_scripting::services::ui_host_recording::{RecordingUiHost, UiCall};
    use radiance_scripting::{ImguiUiHost, RichTextFormatter, TextureResolver};

    use super::OiramRichTextFormatter;

    struct NoTextures;
    impl TextureResolver for NoTextures {
        fn resolve(&mut self, _: i64) -> Option<imgui::TextureId> {
            None
        }
    }

    #[test]
    fn oiram_formatter_parses_tags_breaks_and_forbidden_punctuation() {
        let (recorder, ui) =
            RecordingUiHost::create_with_formatter(Rc::new(OiramRichTextFormatter));
        ui.text_at_native_sc(
            1,
            10.0,
            20.0,
            13.0,
            200.0,
            10.0,
            0.0,
            0.0,
            0.0,
            1.0,
            "甲<colour red=255 green=0 blue=0>乙丙</colour><dc0>丁</dc0><br/><font name=systemBold>戊<x></font>",
        );
        let runs: Vec<_> = recorder
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt {
                    x,
                    y,
                    r,
                    g,
                    b,
                    a,
                    s,
                    ..
                } => Some((*x, *y, [*r, *g, *b, *a], s.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            runs,
            vec![
                (10.0, 20.0, [0.0, 0.0, 0.0, 1.0], "甲".to_string()),
                (23.0, 20.0, [1.0, 0.0, 0.0, 1.0], "乙丙".to_string()),
                (49.0, 20.0, [0.0, 0.0, 0.0, 1.0], "丁".to_string()),
                (10.0, 43.0, [0.0, 0.0, 0.0, 1.0], "戊<x>".to_string()),
            ]
        );

        // Cross-color LEADING_FORBIDDEN punctuation repair preserves each char's color.
        recorder.calls.borrow_mut().clear();
        ui.text_at_native_sc(
            1,
            10.0,
            20.0,
            13.0,
            52.0,
            10.0,
            0.0,
            0.0,
            0.0,
            1.0,
            "甲乙丙<colour red=0 green=0 blue=255>丁</colour>，戊",
        );
        let wrapped: Vec<_> = recorder
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt { y, r, g, b, s, .. } => Some((*y, [*r, *g, *b], s.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            wrapped,
            vec![
                (20.0, [0.0, 0.0, 0.0], "甲".to_string()),
                (20.0, [0.0, 0.0, 0.0], "乙".to_string()),
                (20.0, [0.0, 0.0, 0.0], "丙".to_string()),
                (43.0, [0.0, 0.0, 1.0], "丁".to_string()),
                (43.0, [0.0, 0.0, 0.0], "，戊".to_string()),
            ]
        );
    }

    #[test]
    fn oiram_post_wrap_uses_reserved_widths_and_does_not_cross_hard_breaks() {
        let (recorder, ui) =
            RecordingUiHost::create_with_formatter(Rc::new(OiramRichTextFormatter));
        for scale in [1., 1.5, 2.] {
            for (text, width, expected) in [
                (
                    "AB\"\"\u{754c}",
                    32.5,
                    vec![
                        (0., 0, "A"),
                        (13., 0, "B"),
                        (26., 0, "\""),
                        (0., 1, "\""),
                        (9.75, 1, "\u{754c}"),
                    ],
                ),
                (
                    "AB\"\"\u{754c}",
                    32.49,
                    vec![(0., 0, "A"), (13., 0, "B"), (0., 1, "\"\"\u{754c}")],
                ),
                (
                    "AB\"\"\n\"\u{754c}",
                    32.5,
                    vec![(0., 0, "AB\"\""), (0., 1, "\"\u{754c}")],
                ),
            ] {
                recorder.calls.borrow_mut().clear();
                ui.text_at_native_sc(
                    1,
                    10. * scale,
                    20. * scale,
                    13. * scale,
                    width * scale,
                    10. * scale,
                    0.,
                    0.,
                    0.,
                    1.,
                    text,
                );
                let calls = recorder.calls.borrow();
                let runs: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::TextAt { x, y, s, .. } => Some((*x, *y, s.as_str())),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    runs,
                    expected
                        .into_iter()
                        .map(|(x, line, text)| (
                            (10. + x) * scale,
                            (20. + line as f32 * 23.) * scale,
                            text,
                        ))
                        .collect::<Vec<_>>(),
                    "{text:?}, width {width}, scale {scale}"
                );
            }
        }
    }

    #[test]
    fn oiram_formatter_matches_between_live_and_recorded_hosts() {
        let formatter: Rc<dyn RichTextFormatter> = Rc::new(OiramRichTextFormatter);
        let (_recorder, rec_ui) = RecordingUiHost::create_with_formatter(formatter.clone());
        let live_ui = ImguiUiHost::create_with_formatter(formatter);

        assert_eq!(rec_ui.pixel_aligned_native(28.5), 29.0);
        assert_eq!(rec_ui.pixel_aligned_native(12.25), 12.0);
        assert_eq!(rec_ui.pixel_aligned_native(-0.75), 0.0);

        let mut ctx = crate::test_imgui::context();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [800.0, 600.0];
        ctx.io_mut().delta_time = 1.0 / 60.0;
        ctx.fonts().build_rgba32_texture();
        ctx.fonts().tex_id = imgui::TextureId::new(1);
        let fonts = ctx.fonts().fonts().to_vec();
        let mut textures = NoTextures;

        for dpi in [1.0, 2.0] {
            let ui = ctx.frame();
            let mut frame = ImguiFrameState::new(ui, &mut textures, &fonts, dpi);
            with_imgui_frame(&mut frame, || {
                assert_eq!(
                    live_ui.pixel_aligned_native(28.5),
                    if dpi == 1. { 29. } else { 28.5 }
                );
                assert_eq!(
                    live_ui.pixel_aligned_native(12.25),
                    if dpi == 1. { 12. } else { 12.5 }
                );
                assert_eq!(
                    live_ui.pixel_aligned_native(-0.75),
                    if dpi == 1. { 0. } else { -0.5 }
                );
                if dpi == 1. {
                    assert_eq!(
                        live_ui.pixel_aligned_native(28.5),
                        rec_ui.pixel_aligned_native(28.5)
                    );
                    assert_eq!(
                        live_ui.pixel_aligned_native(-0.75),
                        rec_ui.pixel_aligned_native(-0.75)
                    );
                }
            });
            let _ = ctx.render();
        }
    }
}
