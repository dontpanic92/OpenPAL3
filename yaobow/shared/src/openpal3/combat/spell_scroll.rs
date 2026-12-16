#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScrollLayout {
    pub width: i32,
    pub height: i32,
    pub visible_rows: usize,
    pub slider_height: i32,
    pub position_span: i32,
    pub step_span: i32,
}

impl ScrollLayout {
    /// Native PAL3 `CBListBox` (`202x97`, 5 visible rows, 30px slider; 54px pos / 50px step).
    pub const PAL3_LIST: Self = Self {
        width: 202,
        height: 97,
        visible_rows: 5,
        slider_height: 30,
        position_span: 54,
        step_span: 50,
    };

    /// Native `UIScrollBar` layout (`PAL3Aunpacked.exe` `0x449e3d..0x449e59`, `0x44a5f7..0x44a60f`).
    pub fn for_list(game: crate::GameType, list: [f32; 4], slider_height: i32) -> Self {
        let width = (list[2] - list[0]).round() as i32;
        let height = (list[3] - list[1]).round() as i32;
        if game != crate::GameType::PAL3A && width == 202 && height == 97 && slider_height == 30 {
            return Self::PAL3_LIST;
        }
        let visible_rows = ((height.max(19) as usize) / 19).max(1);
        let span = (height - 28 - slider_height).max(1);
        Self {
            width,
            height,
            visible_rows,
            slider_height,
            position_span: span,
            step_span: span,
        }
    }

    pub fn scroll_left(self) -> i32 {
        self.width - 16
    }

    pub fn down_top(self) -> i32 {
        self.height - 16
    }

    pub fn thumb_max(self) -> i32 {
        (self.height - 14 - self.slider_height).max(14)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SpellScroll {
    pub first: usize,
    layout: ScrollLayout,
    maximum: usize,
    thumb: i32,
    reference: i32,
    zone: u8,
    thumb_pressed: bool,
    arrow_pressed: bool,
    repeat: f32,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ScrollInput {
    pub consumed: bool,
    pub notification: Option<usize>,
}

impl Default for SpellScroll {
    fn default() -> Self {
        Self::new(0, 0)
    }
}

impl SpellScroll {
    pub fn new(count: usize, first: usize) -> Self {
        Self::new_with_layout(ScrollLayout::PAL3_LIST, count, first)
    }

    pub fn new_with_layout(layout: ScrollLayout, count: usize, first: usize) -> Self {
        let maximum = count.saturating_sub(layout.visible_rows);
        let first = first.min(maximum);
        let thumb = Self::position(layout, maximum, first);
        Self {
            first,
            layout,
            maximum,
            thumb,
            reference: thumb,
            zone: 5,
            thumb_pressed: false,
            arrow_pressed: false,
            repeat: 0.,
        }
    }

    // Native PAL3 442000 differs from the 50/range input step in 441730.
    fn position(layout: ScrollLayout, maximum: usize, first: usize) -> i32 {
        if maximum == 0 {
            16
        } else {
            14 + (layout.position_span as usize * first / maximum) as i32
        }
    }

    fn hit(&self, [x, y]: [i32; 2]) -> u8 {
        if !(self.layout.scroll_left()..self.layout.width).contains(&x)
            || !(0..self.layout.height).contains(&y)
        {
            5
        } else if y < 16 {
            0
        } else if y >= self.layout.down_top() {
            1
        } else if self.maximum == 0 {
            5
        } else if (self.thumb..self.thumb + self.layout.slider_height).contains(&y) {
            2
        } else if y < self.thumb {
            3
        } else {
            4
        }
    }

    fn shift(&mut self, down: bool) {
        self.first = if down {
            (self.first + 1).min(self.maximum)
        } else {
            self.first.saturating_sub(1)
        };
    }

    pub fn keyboard_shift(&mut self, down: bool) -> usize {
        self.shift(down);
        let step = if self.maximum == 0 {
            0.
        } else {
            self.layout.step_span as f32 / self.maximum as f32
        };
        self.thumb = (f64::from(self.thumb) + if down { 1. } else { -1. } * f64::from(step)) as i32;
        self.first
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn update(
        &mut self,
        count: usize,
        mouse: [i32; 2],
        wheel: i32,
        clicked: bool,
        held: bool,
        delta: f32,
    ) -> ScrollInput {
        self.update_with_layout(self.layout, count, mouse, wheel, clicked, held, delta)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_with_layout(
        &mut self,
        layout: ScrollLayout,
        count: usize,
        mouse: [i32; 2],
        wheel: i32,
        clicked: bool,
        held: bool,
        delta: f32,
    ) -> ScrollInput {
        if layout != self.layout || count.saturating_sub(layout.visible_rows) != self.maximum {
            *self = Self::new_with_layout(layout, count, 0);
        }
        self.zone = self.hit(mouse);
        self.thumb_pressed = false;
        let mut notify = false;
        let step = if self.maximum == 0 {
            0.
        } else {
            self.layout.step_span as f32 / self.maximum as f32
        };
        match self.zone {
            0 | 1 if clicked => {
                notify = true;
                self.shift(self.zone == 1);
                self.arrow_pressed = true;
                let offset = if self.zone == 1 { step } else { -step };
                self.thumb = (f64::from(self.thumb) + f64::from(offset)) as i32;
            }
            2 if held => {
                self.thumb_pressed = true;
                self.thumb = mouse[1] - self.layout.slider_height / 2;
                let distance = mouse[1] - self.reference;
                if f64::from(distance.abs()) / f64::from(step) >= 1. {
                    notify = true;
                    self.shift(distance > 0);
                }
                self.reference = Self::position(self.layout, self.maximum, self.first);
            }
            3 | 4 if held => {
                notify = true;
                let down = self.zone == 4;
                self.shift(down);
                let distance = if down {
                    mouse[1] - self.thumb
                } else {
                    self.thumb - mouse[1]
                };
                self.thumb = if f64::from(distance) < f64::from(step) {
                    mouse[1]
                } else {
                    (f64::from(self.thumb) + if down { 1. } else { -1. } * f64::from(step)) as i32
                };
            }
            _ => {}
        }
        if self.zone <= 1 && held {
            // Native compares the x87 sum before rounding its stored f32.
            let elapsed = f64::from(self.repeat) + f64::from(delta);
            self.repeat = elapsed as f32;
            if elapsed > 0.5 {
                notify = true;
                self.shift(self.zone == 1);
                self.arrow_pressed = true;
                let offset = if self.zone == 1 { step } else { -step };
                self.thumb = (f64::from(self.thumb) + f64::from(offset)) as i32;
            }
        } else {
            if !held {
                self.arrow_pressed = false;
            }
            self.repeat = 0.;
        }
        if (0..self.layout.width).contains(&mouse[0])
            && (0..self.layout.height).contains(&mouse[1])
            && self.maximum > 0
            && wheel / 120 != 0
        {
            notify = true;
            self.first =
                (self.first as i64 - i64::from(wheel / 120)).clamp(0, self.maximum as i64) as usize;
            self.thumb = Self::position(self.layout, self.maximum, self.first);
            self.reference = self.thumb;
        }
        ScrollInput {
            consumed: self.zone != 5,
            notification: notify.then_some(self.first),
        }
    }

    pub fn pieces(&mut self) -> Vec<(usize, [i32; 4])> {
        let left = self.layout.scroll_left();
        let right = self.layout.width;
        let down_top = self.layout.down_top();
        let height = self.layout.height;
        let mut pieces = vec![
            (
                if self.zone == 0 {
                    5 + usize::from(self.arrow_pressed)
                } else {
                    4
                },
                [left, 0, right, 16],
            ),
            (
                if self.zone == 1 {
                    8 + usize::from(self.arrow_pressed)
                } else {
                    7
                },
                [left, down_top, right, height],
            ),
        ];
        if self.maximum > 0 {
            if self.thumb <= 14 {
                self.thumb = 14;
                self.first = 0;
            }
            self.thumb = self.thumb.min(self.layout.thumb_max());
            pieces.push((
                if self.zone == 2 {
                    1 + usize::from(self.thumb_pressed)
                } else {
                    0
                },
                [
                    left - 5,
                    self.thumb,
                    left + 21,
                    self.thumb + self.layout.slider_height,
                ],
            ));
        }
        pieces
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_state(scroll: &SpellScroll, native: &serde_json::Value) {
        assert_eq!(scroll.first, native["value"].as_u64().unwrap() as usize);
        assert_eq!(scroll.thumb, native["thumb"].as_i64().unwrap() as i32);
        assert_eq!(scroll.zone, native["zone"].as_u64().unwrap() as u8);
        assert_eq!(scroll.repeat, native["repeat"].as_f64().unwrap() as f32);
        assert_eq!(
            scroll.reference,
            native["reference"].as_i64().unwrap() as i32
        );
        assert_eq!(
            scroll.thumb_pressed,
            native["thumb_pressed"].as_bool().unwrap()
        );
        assert_eq!(
            scroll.arrow_pressed,
            native["arrow_pressed"].as_bool().unwrap()
        );
    }

    fn assert_pieces(scroll: &mut SpellScroll, native: &serde_json::Value) {
        let expected: Vec<_> = native
            .as_array()
            .unwrap()
            .iter()
            .map(|image| {
                (
                    image["image"].as_u64().unwrap() as usize,
                    std::array::from_fn(|i| image["rect"][i].as_i64().unwrap() as i32),
                )
            })
            .collect();
        assert_eq!(scroll.pieces(), expected);
    }

    fn apply_step(scroll: &mut SpellScroll, step: &serde_json::Value) {
        assert_state(scroll, &step["before"]);
        let input = scroll.update(
            scroll.maximum + 5,
            std::array::from_fn(|i| step["mouse"][i].as_i64().unwrap() as i32),
            step["wheel"].as_i64().unwrap() as i32,
            step["edge"] == 1,
            step["flags"] == 1,
            step["delta"].as_f64().unwrap() as f32,
        );
        assert_eq!(
            input.consumed,
            step["consumed"].as_bool().unwrap(),
            "{step}"
        );
        let expected: Vec<_> = input
            .notification
            .into_iter()
            .map(|value| vec![1005, 1, value])
            .collect();
        let events: Vec<Vec<usize>> = serde_json::from_value(step["events"].clone()).unwrap();
        assert_eq!(events, expected, "{step}");
        assert_state(scroll, &step["after"]);
        assert_pieces(scroll, &step["images"]);
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_PHYSICAL_MOUSE_ORACLE from local original executable"]
    fn original_physical_mouse_drives_scroll_state_and_pressed_artwork() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_PHYSICAL_MOUSE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let mut mouse = super::super::spell_selection::SpellMouse::default();
            let mut scroll = SpellScroll::new(8, 0);
            for step in case["steps"].as_array().unwrap() {
                let input =
                    mouse.update(step["down"] == true, step["now"].as_u64().unwrap() as u32);
                scroll.update(
                    8,
                    std::array::from_fn(|i| step["mouse"][i].as_i64().unwrap() as i32),
                    0,
                    input.clicked,
                    input.held,
                    step["milliseconds"].as_f64().unwrap() as f32 / 1000.,
                );
                assert_state(&scroll, &step["scrollbar"]);
                assert_pieces(&mut scroll, &step["images"]);
                assert_state(&scroll, &step["painted_scrollbar"]);
            }
        }
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_SCROLL_ORACLE from local original executable"]
    fn original_spell_scroll_layouts_inputs_and_held_arrows_match() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_SCROLL_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["geometry"].as_array().unwrap() {
            let mut scroll = SpellScroll::new(
                case["count"].as_u64().unwrap() as usize,
                case["requested"].as_u64().unwrap() as usize,
            );
            assert_state(&scroll, &case["state"]);
            assert_pieces(&mut scroll, &case["images"]);
        }
        for case in native["inputs"].as_array().unwrap() {
            let mut scroll = SpellScroll::new(
                case["count"].as_u64().unwrap() as usize,
                case["requested"].as_u64().unwrap() as usize,
            );
            apply_step(&mut scroll, &case["step"]);
        }
        let mut scroll = SpellScroll::new(8, 0);
        for step in native["held"].as_array().unwrap() {
            apply_step(&mut scroll, step);
        }
        for sequence in native["sequences"].as_array().unwrap() {
            let mut scroll = SpellScroll::new(
                sequence["count"].as_u64().unwrap() as usize,
                sequence["requested"].as_u64().unwrap() as usize,
            );
            for step in sequence["steps"].as_array().unwrap() {
                apply_step(&mut scroll, step);
            }
        }
        for case in native["selections"].as_array().unwrap() {
            let rect = super::super::spell_selection::selection_rect(
                case["hovered"].as_u64().unwrap() as usize,
            );
            let expected = [41. + rect[0], 356. + rect[3], 41. + rect[2], 356. + rect[1]];
            for (index, coordinate) in expected.into_iter().enumerate() {
                assert_eq!(coordinate, case["quads"][0][index].as_f64().unwrap() as f32,);
            }
        }
    }

    #[test]
    fn whole_row_wheel_is_list_scoped_and_thumb_is_not_proportional() {
        let mut scroll = SpellScroll::new(8, 0);
        assert_eq!(
            scroll.update(8, [100, 30], -240, false, false, 0.),
            ScrollInput {
                consumed: false,
                notification: Some(2)
            },
        );
        assert_eq!(scroll.first, 2);
        assert_eq!(scroll.pieces()[2], (0, [181, 50, 207, 80]));
        scroll.update(8, [203, 30], -120, false, false, 0.);
        assert_eq!(scroll.first, 2);
        scroll.update(8, [100, 30], -120, false, false, 0.);
        assert_eq!(scroll.first, 3);
        assert_eq!(scroll.pieces()[2], (0, [181, 53, 207, 83]));
        scroll.update(3, [100, 30], -120, false, false, 0.);
        assert_eq!(scroll.first, 0);
        assert_eq!(scroll.pieces().len(), 2);
        assert_eq!(
            scroll.update(3, [190, 8], 0, true, false, 0.),
            ScrollInput {
                consumed: true,
                notification: Some(0)
            },
        );
        assert_eq!(
            scroll.update(3, [190, 24], 0, false, false, 0.),
            ScrollInput {
                consumed: false,
                notification: None
            },
        );
    }

    #[test]
    fn arrows_repeat_strictly_after_delay_and_reset_on_release_or_leave() {
        let mut scroll = SpellScroll::new(8, 0);
        scroll.update(8, [190, 88], 0, true, true, 0.5);
        assert_eq!(scroll.first, 1);
        scroll.pieces();
        scroll.update(8, [190, 88], 0, false, true, 0.);
        assert_eq!(scroll.first, 1);
        scroll.update(8, [190, 88], 0, false, true, 1e-8);
        assert_eq!(scroll.first, 2);
        scroll.update(8, [300, 88], 0, false, true, 0.1);
        assert_eq!(scroll.repeat, 0.);
        scroll.update(8, [190, 88], 0, false, true, 0.5);
        assert_eq!(scroll.first, 2);
        scroll.update(8, [190, 88], 0, false, false, 0.1);
        assert_eq!(scroll.repeat, 0.);
        assert_eq!(scroll.pieces()[1].0, 8);
    }
}
