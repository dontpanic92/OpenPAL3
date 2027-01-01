use fileformats::swd5::gui::GuiWidget;
use imgui::{DrawListMut, Ui};

type Color = [f32; 4];

#[derive(Clone, Copy)]
pub(super) enum StoryPosition {
    Default,
    Positioned([f32; 2]),
    Anywhere([f32; 2]),
}

pub(super) fn story_offset(
    story_panel: [f32; 4],
    [width, height]: [f32; 2],
    legacy: bool,
    position: StoryPosition,
) -> [f32; 2] {
    let [x, y, w, h] = story_panel;
    let [new_x, new_y] = match (legacy, position) {
        (_, StoryPosition::Anywhere(pos)) | (true, StoryPosition::Positioned(pos)) => pos,
        (true, StoryPosition::Default) => [x, y],
        (false, StoryPosition::Positioned(_)) => [(width - w) * 0.5, height - h],
        // The HUD's centered narration uses a 40-unit lift on its design canvas.
        (false, StoryPosition::Default) => [(width - w) * 0.5, (height - h) * 0.5 - 40.0],
    };
    [new_x - x, new_y - y]
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fill: Color,
    border: Color,
}

enum Escape {
    LiteralBracket,
    Newline,
    Reset,
    Color(Color),
    Border(Color),
}

fn escape(s: &str) -> Option<(Escape, usize)> {
    if s.starts_with("~[[") {
        return Some((Escape::LiteralBracket, 3));
    }
    let bytes = s.as_bytes();
    let control = bytes.get(2)?.to_ascii_uppercase();
    if bytes.get(3) == Some(&b']') {
        return match control {
            b'L' => Some((Escape::Newline, 4)),
            b'R' => Some((Escape::Reset, 4)),
            _ => None,
        };
    }
    if !matches!(control, b'C' | b'B') || bytes.get(6) != Some(&b']') {
        return None;
    }
    let channel = |b: u8| {
        let value = match b.to_ascii_uppercase() {
            b'0'..=b'9' => b - b'0',
            b'A'..=b'F' => b.to_ascii_uppercase() - b'A' + 10,
            b'G' => return Some(1.0),
            _ => return None,
        };
        Some(f32::from(value * value) / 255.0)
    };
    let color = [
        channel(bytes[3])?,
        channel(bytes[4])?,
        channel(bytes[5])?,
        1.0,
    ];
    Some((
        if control == b'C' {
            Escape::Color(color)
        } else {
            Escape::Border(color)
        },
        7,
    ))
}

fn styled_chars(mut text: &str, base: Style, mut emit: impl FnMut(char, Style)) {
    let mut style = base;
    while let Some(ch) = text.chars().next() {
        if text.starts_with("~[") {
            if let Some((tag, len)) = escape(text) {
                match tag {
                    Escape::LiteralBracket => {
                        emit('~', style);
                        emit('[', style);
                    }
                    Escape::Newline => emit('\n', style),
                    Escape::Reset => style = base,
                    Escape::Color(color) => style.fill = color,
                    Escape::Border(color) => style.border = color,
                }
                text = &text[len..];
                continue;
            }
        }
        if ch != '\r' {
            emit(ch, style);
        }
        text = &text[ch.len_utf8()..];
    }
}

pub(super) fn plain_text(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    styled_chars(
        text,
        Style {
            fill: [0.0; 4],
            border: [0.0; 4],
        },
        |ch, _| plain.push(ch),
    );
    plain
}

struct Run {
    position: [f32; 2],
    style: Style,
    text: String,
}

fn wrap(
    text: &str,
    base: Style,
    width: f32,
    line_height: f32,
    mut advance: impl FnMut(char) -> f32,
) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut x = 0.0;
    let mut y = 0.0;
    styled_chars(text, base, |ch, style| {
        let size = if ch == '\n' { 0.0 } else { advance(ch) };
        if ch == '\n' || (x > 0.0 && x + size > width) {
            x = 0.0;
            y += line_height;
            if ch == '\n' || ch == ' ' {
                return;
            }
        }
        if let Some(run) = runs
            .last_mut()
            .filter(|r| r.position[1] == y && r.style == style)
        {
            run.text.push(ch);
        } else {
            runs.push(Run {
                position: [x, y],
                style,
                text: ch.to_string(),
            });
        }
        x += size;
    });
    runs
}

pub(super) fn draw_label(
    ui: &Ui,
    draw: &DrawListMut<'_>,
    widget: &GuiWidget,
    [x, y, w, h]: [f32; 4],
    scale: f32,
    text: &str,
) {
    let [left, top, right, bottom] = widget.text_view;
    let min = [
        x + left.unwrap_or(0.0) * scale,
        y + top.unwrap_or(0.0) * scale,
    ];
    let max = [
        x + right.map_or(w, |v| v * scale),
        y + bottom.map_or(h, |v| v * scale),
    ];
    if max[0] <= min[0] || max[1] <= min[1] {
        return;
    }
    // The fontID schema uses the retail GUI manager's five registered point sizes.
    let size = widget
        .font_id
        .and_then(|id| [12.0, 16.0, 18.0, 20.0, 22.0].get(id as usize).copied())
        .unwrap_or(widget.font_size)
        * scale;
    let font_scale = size / ui.current_font_size();
    if !font_scale.is_finite() || font_scale <= 0.0 {
        return;
    }
    let base = Style {
        fill: widget.font_color_normal,
        border: widget.font_border_color,
    };
    let runs = wrap(
        text,
        base,
        max[0] - min[0],
        size + widget.line_spacing * scale,
        |ch| unsafe {
            let font = imgui::sys::igGetFont();
            imgui::sys::ImFont_GetCharAdvance(font, ch as u32) * size / (*font).FontSize
        },
    );
    ui.set_window_font_scale(font_scale);
    draw.with_clip_rect_intersect(min, max, || {
        for run in runs {
            let pos = [min[0] + run.position[0], min[1] + run.position[1]];
            if pos[1] >= max[1] {
                break;
            }
            if run.style.border[3] > 0.0 {
                for [dx, dy] in [[-scale, 0.0], [scale, 0.0], [0.0, -scale], [0.0, scale]] {
                    draw.add_text([pos[0] + dx, pos[1] + dy], run.style.border, &run.text);
                }
            }
            draw.add_text(pos, run.style.fill, &run.text);
        }
    });
    ui.set_window_font_scale(1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_controls_do_not_take_space_or_reset_at_a_wrap() {
        let base = Style {
            fill: [1.0; 4],
            border: [0.0; 4],
        };
        let runs = wrap("甲~[Cf0g]乙丙~[L]丁~[r]戊", base, 20.0, 12.0, |_| 10.0);
        assert_eq!(
            runs.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
            ["甲", "乙", "丙", "丁", "戊"]
        );
        assert_eq!(runs[1].position, [10.0, 0.0]);
        assert_eq!(runs[2].position, [0.0, 12.0]);
        assert_eq!(runs[3].position, [0.0, 24.0]);
        assert_eq!(runs[3].style.fill, [225.0 / 255.0, 0.0, 1.0, 1.0]);
        assert!(runs[4].style == base);
    }

    #[test]
    fn plain_text_keeps_escaped_and_unrecognized_sequences() {
        assert_eq!(
            plain_text("~[CF00]甲~[R]~[L]~[[R] ~[oops] ~[CB"),
            "甲\n~[R] ~[oops] ~[CB"
        );
    }

    #[test]
    fn styled_label_draws_colored_glyphs_inside_its_widget() {
        let layout = fileformats::swd5::gui::GuiLayout::parse(
            "[label]\nfontSize=28\nfontColorNormal=ffffffff\n",
        );
        let widget = layout.get("label").unwrap();
        let mut ctx = crate::test_imgui::context();
        ctx.set_ini_filename(None);
        ctx.io_mut().display_size = [640.0, 480.0];
        ctx.fonts().build_rgba32_texture();
        let ui = ctx.frame();
        ui.window("prompt test")
            .position([0.0, 0.0], imgui::Condition::Always)
            .size([640.0, 480.0], imgui::Condition::Always)
            .flags(imgui::WindowFlags::NO_DECORATION | imgui::WindowFlags::NO_BACKGROUND)
            .build(|| {
                draw_label(
                    ui,
                    &ui.get_window_draw_list(),
                    widget,
                    [100.0, 120.0, 160.0, 60.0],
                    1.0,
                    "A~[CF00]B~[R]C",
                );
            });
        let data = ctx.render();
        let vertices: Vec<_> = data
            .draw_lists()
            .flat_map(|list| list.vtx_buffer())
            .collect();
        let red: Vec<_> = vertices
            .iter()
            .filter(|vertex| vertex.col == [225, 0, 0, 255])
            .collect();
        assert_eq!(red.len(), 4);
        assert!(
            red.iter().all(|v| {
                (100.0..260.0).contains(&v.pos[0]) && (120.0..180.0).contains(&v.pos[1])
            })
        );
        assert!(
            vertices
                .iter()
                .any(|v| v.col == [255; 4] && v.pos[0] > red[1].pos[0])
        );
    }

    #[test]
    fn story_position_depends_on_widget_and_canvas() {
        let panel = [130.0, 170.0, 460.0, 88.0];
        assert_eq!(
            story_offset(panel, [800.0, 600.0], true, StoryPosition::Default),
            [0.0, 0.0]
        );
        let xy = StoryPosition::Positioned([200.0, 230.0]);
        assert_eq!(story_offset(panel, [800.0, 600.0], true, xy), [70.0, 60.0]);
        assert_eq!(
            story_offset(panel, [1024.0, 768.0], false, xy),
            [152.0, 510.0]
        );
        assert_eq!(
            story_offset(panel, [1024.0, 768.0], false, StoryPosition::Default),
            [152.0, 130.0]
        );
        assert_eq!(
            story_offset(
                panel,
                [1024.0, 768.0],
                false,
                StoryPosition::Anywhere([250.0, 260.0]),
            ),
            [120.0, 90.0]
        );
    }
}
