use super::canvas::Pointer;

pub(super) const BUTTON: [f64; 4] = [359., 277., 449., 303.];

pub(crate) struct DividendNotice {
    pub(super) text: String,
    elapsed: Option<f32>,
    held: i32,
}

impl DividendNotice {
    pub(crate) fn new(text: String) -> Self {
        Self { text, elapsed: None, held: -1 }
    }

    pub(super) fn ready(&self) -> bool {
        self.elapsed.is_some_and(|elapsed| elapsed > 0.6)
    }

    pub(crate) fn tick(&mut self, dt: f32) {
        if !self.ready() {
            self.elapsed = Some(self.elapsed.map_or(0., |elapsed| elapsed + dt));
        }
    }

    pub(super) fn respond(&mut self, enter: bool, pointer: Pointer) -> bool {
        if !self.ready() {
            return false;
        }
        let [x0, y0, x1, y1] = BUTTON;
        let clicked = pointer.button(&mut self.held, 0, pointer.over(x0, y0, x1 - x0, y1 - y0));
        if pointer.release {
            self.held = -1;
        }
        enter || clicked
    }

    pub(super) fn button_pressed(&self) -> bool {
        self.held == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer(x: f64, press: bool, release: bool, down: bool) -> Pointer {
        Pointer { x, y: 280., press, release, down }
    }

    #[test]
    fn hockshop_dividend_arms_after_the_threshold_frame_and_never_times_out() {
        let mut notice = DividendNotice::new("Dividend: 10".into());
        let idle = pointer(400., false, false, false);
        notice.tick(1.);
        assert!(!notice.respond(true, idle));
        notice.tick(0.6);
        assert!(!notice.respond(true, idle));
        notice.tick(0.001);
        assert!(notice.ready());
        notice.tick(60.);
        assert!(!notice.respond(false, idle));
        assert!(notice.respond(true, idle));
    }

    #[test]
    fn hockshop_dividend_requires_a_press_and_release_inside_the_button() {
        let mut notice = DividendNotice::new("Dividend: 10".into());
        let press = pointer(400., true, false, true);
        let release = pointer(400., false, true, false);
        assert!(!notice.respond(false, press));
        notice.tick(0.);
        notice.tick(0.601);
        assert!(!notice.respond(false, release));
        assert!(!notice.respond(false, pointer(350., true, false, true)));
        assert!(!notice.respond(false, release));
        assert!(!notice.respond(false, press));
        assert!(!notice.respond(false, pointer(450., false, true, false)));
        assert!(!notice.respond(false, release));
        assert!(!notice.respond(false, press));
        assert!(notice.respond(false, release));
    }
}
