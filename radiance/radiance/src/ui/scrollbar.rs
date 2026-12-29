use super::{
    ControlKind, ScrollBarPart, ThumbVisual, UiRect,
    surface::{UiSurface, draw_visual},
    tree::WidgetInput,
};

#[derive(Clone, Copy, Debug)]
pub struct ScrollBarPolicy {
    /// Keep fractional values during thumb motion instead of rounding up to a whole unit.
    pub continuous_drag: bool,
    /// Repeat track paging while the pointer is held. End buttons retain their own repeat.
    pub repeat_track: bool,
}

impl Default for ScrollBarPolicy {
    fn default() -> Self {
        Self {
            continuous_drag: false,
            repeat_track: true,
        }
    }
}

/// Geometry and hover sampled before the scrollbar advances. The thumb is
/// painted at the new value, but press admission uses where it was grabbed.
pub(super) struct ScrollBarFrame {
    rect: UiRect,
    pub(super) track: UiRect,
    up_rect: UiRect,
    down_rect: UiRect,
    scale: f32,
    vertical: bool,
    track_origin: f32,
    track_span: f32,
    thumb_len: f32,
    thumb_cross: Option<(f32, f32)>,
    travel: f32,
    min: f32,
    range: f32,
    enabled: bool,
    thumb_hovered: bool,
    up_hovered: bool,
    down_hovered: bool,
}

fn draw_thumb(
    surface: &dyn UiSurface,
    thumb: &ThumbVisual,
    rect: UiRect,
    scale: f32,
    enabled: bool,
    dragging: bool,
    hovered: bool,
) {
    match thumb {
        ThumbVisual::Single(states) => {
            let visual = states.pick(enabled, dragging, hovered, false);
            draw_visual(surface, visual, rect);
        }
        ThumbVisual::ThreeSlice {
            normal,
            hover,
            cap_h,
        } => {
            let slice = if dragging || hovered { hover } else { normal };
            let cap = (*cap_h * scale).min(rect.height * 0.5);
            let mid_h = (rect.height - cap * 2.0).max(0.0);
            draw_visual(
                surface,
                &slice[0],
                UiRect::new(rect.x, rect.y, rect.width, cap),
            );
            if mid_h > 0.0 {
                draw_visual(
                    surface,
                    &slice[1],
                    UiRect::new(rect.x, rect.y + cap, rect.width, mid_h),
                );
            }
            draw_visual(
                surface,
                &slice[2],
                UiRect::new(rect.x, rect.y + cap + mid_h, rect.width, cap),
            );
        }
    }
}

impl ScrollBarFrame {
    pub(super) fn new(
        kind: &ControlKind,
        rect: UiRect,
        scale: f32,
        enabled: bool,
        input: WidgetInput,
    ) -> Self {
        let ControlKind::ScrollBar {
            vertical,
            min,
            max,
            value,
            up,
            down,
            end_size,
            thumb_len,
            track_pad_start,
            track_pad_end,
            track_cross,
            thumb_cross,
            ..
        } = kind
        else {
            unreachable!("scrollbar geometry requires a scrollbar");
        };
        let vertical = *vertical;
        let end = *end_size * scale;
        let pad_start = *track_pad_start * scale + end;
        let pad_end = *track_pad_end * scale + end;
        let track_origin = if vertical { rect.y } else { rect.x } + pad_start;
        let track_span =
            (if vertical { rect.height } else { rect.width } - pad_start - pad_end).max(0.0);
        let track = match *track_cross {
            Some((off, size)) if vertical => {
                UiRect::new(rect.x + off * scale, track_origin, size * scale, track_span)
            }

            Some((off, size)) => {
                UiRect::new(track_origin, rect.y + off * scale, track_span, size * scale)
            }
            None => rect,
        };
        let thumb_len = (*thumb_len * scale).clamp(1.0, track_span.max(1.0));
        let travel = (track_span - thumb_len).max(0.0);
        let range = (*max - *min).max(0.0);
        let enabled = enabled && range > 0.0 && travel > 0.0;
        let (up_rect, down_rect) = if vertical {
            (
                UiRect::new(rect.x, rect.y, rect.width, end),
                UiRect::new(rect.x, rect.y + rect.height - end, rect.width, end),
            )
        } else {
            (
                UiRect::new(rect.x, rect.y, end, rect.height),
                UiRect::new(rect.x + rect.width - end, rect.y, end, rect.height),
            )
        };
        let mut frame = Self {
            rect,
            track,
            up_rect,
            down_rect,
            scale,
            vertical,
            track_origin,
            track_span,
            thumb_len,
            thumb_cross: *thumb_cross,
            travel,
            min: *min,
            range,
            enabled,
            thumb_hovered: false,
            up_hovered: enabled && end > 0.0 && up.is_some() && input.over(up_rect),
            down_hovered: enabled && end > 0.0 && down.is_some() && input.over(down_rect),
        };
        frame.thumb_hovered = enabled && input.over(frame.thumb_rect(*value));
        frame
    }

    fn thumb_pos(&self, value: f32) -> f32 {
        if self.range > 0.0 {
            self.track_origin + ((value - self.min) / self.range).clamp(0.0, 1.0) * self.travel
        } else {
            self.track_origin
        }
    }

    fn thumb_rect(&self, value: f32) -> UiRect {
        let pos = self.thumb_pos(value);
        let rect = self.rect;
        let (offset, size) = self.thumb_cross.map_or_else(
            || {
                (
                    0.0,
                    if self.vertical {
                        rect.width
                    } else {
                        rect.height
                    },
                )
            },
            |(offset, size)| (offset * self.scale, size * self.scale),
        );
        if self.vertical {
            UiRect::new(rect.x + offset, pos, size, self.thumb_len)
        } else {
            UiRect::new(pos, rect.y + offset, self.thumb_len, size)
        }
    }

    pub(super) fn update(
        &self,
        kind: &mut ControlKind,
        input: WidgetInput,
        dt: f32,
        policy: ScrollBarPolicy,
    ) -> Option<u32> {
        let ControlKind::ScrollBar {
            min,
            max,
            value,
            step,
            page,
            click_sound,
            active_part,
            repeat_timer,
            thumb_start,
            ..
        } = kind
        else {
            unreachable!("scrollbar interaction requires a scrollbar");
        };
        let cursor = if self.vertical { input.y } else { input.x };
        let thumb_pos = self.thumb_pos(*value);
        if self.enabled
            && *active_part == Some(ScrollBarPart::Thumb)
            && (input.released || (input.held && !input.pressed))
        {
            let (grab, start_val) = *thumb_start;
            let delta = f64::from(cursor - grab) * f64::from(self.range) / f64::from(self.travel);
            let next = f64::from(start_val) + delta;
            let next = if policy.continuous_drag {
                next
            } else {
                next.ceil()
            };
            *value = next.clamp(f64::from(*min), f64::from(*max)) as f32;
        }
        if !self.enabled || !input.held {
            *active_part = None;
        } else if input.pressed {
            *active_part = None;
            if self.thumb_hovered {
                *active_part = Some(ScrollBarPart::Thumb);
                *thumb_start = (cursor, *value);
                return *click_sound;
            } else if self.up_hovered || self.down_hovered {
                let dir = if self.up_hovered { -1 } else { 1 };
                *active_part = Some(ScrollBarPart::Step(dir));
                *repeat_timer = 0.3;
                *value = (*value + dir as f32 * (*step).max(1.0)).clamp(*min, *max);
                return *click_sound;
            } else if input.over(self.rect) {
                let dir = if cursor < thumb_pos { -1 } else { 1 };
                *active_part = Some(ScrollBarPart::Page(dir));
                *repeat_timer = 0.3;
                *value = (*value + dir as f32 * (*page).max(1.0)).clamp(*min, *max);
            }
        } else if let Some(part) = *active_part {
            let (dir, increment) = match part {
                ScrollBarPart::Thumb => return None,
                ScrollBarPart::Step(dir) => (dir, *step),
                ScrollBarPart::Page(dir) => {
                    if !policy.repeat_track {
                        return None;
                    }
                    let (start, end) = if dir < 0 {
                        (self.track_origin, thumb_pos)
                    } else {
                        (
                            thumb_pos + self.thumb_len,
                            self.track_origin + self.track_span,
                        )
                    };
                    let span = (end - start).max(0.0);
                    let rect = self.rect;
                    let page_rect = if self.vertical {
                        UiRect::new(rect.x, start, rect.width, span)
                    } else {
                        UiRect::new(start, rect.y, span, rect.height)
                    };
                    if !input.over(page_rect) {
                        return None;
                    }
                    (dir, *page)
                }
            };
            *repeat_timer -= dt;
            if *repeat_timer <= 0.0 {
                *repeat_timer = 0.1 - (-*repeat_timer).rem_euclid(0.1);
                *value = (*value + dir as f32 * increment.max(1.0)).clamp(*min, *max);
            }
        }
        None
    }

    pub(super) fn paint_parts(&self, kind: &ControlKind, surface: &dyn UiSurface, focused: bool) {
        let ControlKind::ScrollBar {
            value,
            up,
            down,
            thumb,
            thumb_len,
            active_part,
            ..
        } = kind
        else {
            unreachable!("scrollbar painting requires a scrollbar");
        };
        let state = |part, hovered| {
            let pressed = *active_part == Some(part);
            (
                pressed,
                if active_part.is_some() {
                    pressed
                } else {
                    hovered
                },
            )
        };
        for (visuals, rect, dir, hovered) in [
            (up, self.up_rect, -1, self.up_hovered),
            (down, self.down_rect, 1, self.down_hovered),
        ] {
            if let Some(visuals) = visuals {
                let (pressed, hovered) = state(ScrollBarPart::Step(dir), hovered);
                draw_visual(
                    surface,
                    visuals.pick(self.enabled, pressed, hovered, false),
                    rect,
                );
            }
        }
        if self.enabled || (up.is_some() && *thumb_len > 0.0) {
            let (pressed, hovered) = state(ScrollBarPart::Thumb, self.thumb_hovered);
            draw_thumb(
                surface,
                thumb,
                self.thumb_rect(*value),
                self.scale,
                self.enabled,
                pressed,
                hovered || focused,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        StateVisuals, UiVisual,
        surface::mock::{DrawOp, MockUiSurface},
    };

    #[test]
    fn repaint_does_not_repeat_scrollbar_input_or_advance_repeat_timer() {
        let frame_rect = UiRect::new(0.0, 0.0, 20.0, 100.0);
        let mut bar = ControlKind::ScrollBar {
            vertical: true,
            min: 0.0,
            max: 60.0,
            value: 0.0,
            step: 10.0,
            page: 20.0,
            up: None,
            down: Some(StateVisuals {
                normal: UiVisual::Symbol(1),
                ..StateVisuals::default()
            }),
            end_size: 10.0,
            thumb: ThumbVisual::Single(StateVisuals {
                normal: UiVisual::Symbol(2),
                ..StateVisuals::default()
            }),
            thumb_len: 20.0,
            click_sound: Some(5),
            active_part: None,
            repeat_timer: 0.0,
            thumb_start: (0.0, 0.0),
            track_pad_start: 0.0,
            track_pad_end: 0.0,
            track_cross: None,
            thumb_cross: None,
        };
        let press = WidgetInput {
            x: 10.0,
            y: 95.0,
            hovered: true,
            pressed: true,
            held: true,
            released: false,
            double_clicked: false,
        };
        let frame = ScrollBarFrame::new(&bar, frame_rect, 1.0, true, press);
        assert_eq!(
            frame.update(&mut bar, press, 0.2, ScrollBarPolicy::default()),
            Some(5)
        );

        let surface = MockUiSurface::new();
        frame.paint_parts(&bar, &surface, false);
        frame.paint_parts(&bar, &surface, false);
        let one_paint = [
            DrawOp::Symbol(1, UiRect::new(0.0, 90.0, 20.0, 10.0)),
            DrawOp::Symbol(2, UiRect::new(0.0, 20.0, 20.0, 20.0)),
        ];
        assert_eq!(surface.ops(), [&one_paint[..], &one_paint[..]].concat());

        let held = WidgetInput {
            pressed: false,
            ..press
        };
        let frame = ScrollBarFrame::new(&bar, frame_rect, 1.0, true, held);
        assert_eq!(
            frame.update(&mut bar, held, 0.2, ScrollBarPolicy::default()),
            None
        );
        assert!(matches!(bar, ControlKind::ScrollBar { value: 10.0, .. }));
        assert_eq!(
            frame.update(&mut bar, held, 0.2, ScrollBarPolicy::default()),
            None
        );
        assert!(matches!(bar, ControlKind::ScrollBar { value: 20.0, .. }));

        let policy = ScrollBarPolicy {
            repeat_track: false,
            ..ScrollBarPolicy::default()
        };
        let track_press = WidgetInput { y: 82., ..press };
        let frame = ScrollBarFrame::new(&bar, frame_rect, 1., true, track_press);
        frame.update(&mut bar, track_press, 0., policy);
        assert!(matches!(bar, ControlKind::ScrollBar { value: 40.0, .. }));
        let held = WidgetInput {
            pressed: false,
            ..track_press
        };
        let frame = ScrollBarFrame::new(&bar, frame_rect, 1., true, held);
        frame.update(&mut bar, held, 1., policy);
        assert!(matches!(bar, ControlKind::ScrollBar { value: 40.0, .. }));
    }
}
