#[derive(Default)]
pub(super) struct UiTimer {
    remaining: i32,
    displayed: Option<i32>,
    callback: String,
    deadlines: Vec<f32>,
}

impl UiTimer {
    pub(super) fn start(&mut self, seconds: i32, callback: String) -> Option<&str> {
        self.remaining = seconds;
        self.callback = callback;
        self.deadlines.clear();
        self.deadlines.push(1.);
        self.publish()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn pause(&mut self) {
        self.deadlines.clear();
    }

    pub(super) fn resume(&mut self) {
        if !self.callback.is_empty() {
            self.deadlines.push(1.);
        }
    }

    pub(super) fn remaining(&self) -> i32 {
        self.remaining
    }

    pub(super) fn displayed(&self) -> Option<i32> {
        self.displayed
    }

    pub(super) fn tick(&mut self, dt: f32) -> Option<&str> {
        if !dt.is_finite() || dt <= 0. {
            return None;
        }
        let mut due = 0;
        for deadline in &mut self.deadlines {
            if *deadline < dt {
                *deadline = (1. - (dt - *deadline)).max(0.);
                due += 1;
            } else {
                *deadline -= dt;
            }
        }
        for _ in 0..due {
            if self.publish().is_some() {
                return Some(&self.callback);
            }
        }
        None
    }

    // Retail renders the old count, then decrements it. The save field sees
    // the new count; a tick displaying zero clears the caption immediately.
    fn publish(&mut self) -> Option<&str> {
        self.displayed = Some(self.remaining);
        self.remaining = self.remaining.wrapping_sub(1);
        if self.remaining < 0 {
            self.displayed = None;
            self.deadlines.clear();
            return Some(&self.callback);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::UiTimer;

    #[test]
    fn ui_timer_uses_strict_deadlines_and_caps_each_scheduler_pass() {
        let mut timer = UiTimer::default();
        assert_eq!(timer.start(3, "expiry".into()), None);
        assert_eq!((timer.displayed(), timer.remaining()), (Some(3), 2));
        assert_eq!(timer.tick(1.), None);
        assert_eq!(timer.displayed(), Some(3));
        assert_eq!(timer.tick(4.), None);
        assert_eq!(timer.displayed(), Some(2));
        assert_eq!(timer.tick(0.125), None);
        assert_eq!(timer.displayed(), Some(1));
        assert_eq!(timer.tick(1.), Some("expiry"));
        assert_eq!((timer.displayed(), timer.remaining()), (None, -1));
        assert_eq!(timer.tick(1.), None);
    }

    #[test]
    fn ui_timer_pause_keeps_caption_and_resume_uses_a_fresh_interval() {
        let mut timer = UiTimer::default();
        timer.start(2, "old".into());
        timer.tick(0.75);
        timer.pause();
        timer.tick(20.);
        assert_eq!((timer.displayed(), timer.remaining()), (Some(2), 1));
        timer.resume();
        timer.tick(0.5);
        assert_eq!(timer.displayed(), Some(2));
        assert_eq!(timer.start(1, "new".into()), None);
        assert_eq!(timer.tick(1.), None);
        assert_eq!(timer.tick(0.125), Some("new"));
        timer.clear();
        timer.resume();
        assert_eq!(timer.tick(20.), None);
        assert_eq!((timer.displayed(), timer.remaining()), (None, 0));
        assert_eq!(timer.start(0, "immediate".into()), Some("immediate"));
    }
}
