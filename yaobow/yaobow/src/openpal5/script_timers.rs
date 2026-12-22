struct Timer<T> {
    callback: T,
    delay: f32,
    elapsed: f32,
}

pub(super) struct ScriptTimers<T>(Vec<Timer<T>>);

impl<T> Default for ScriptTimers<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> ScriptTimers<T> {
    pub(super) fn add(&mut self, delay: f32, callback: T) {
        self.0.push(Timer {
            callback,
            delay,
            elapsed: 0.,
        });
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn advance(&mut self, dt: f32) -> Option<T> {
        if !dt.is_finite() || dt <= 0. {
            return None;
        }
        // Retail stops at the first expiry, before advancing any later timer.
        let index = self.0.iter_mut().position(|timer| {
            timer.elapsed += dt;
            timer.elapsed >= timer.delay
        })?;
        Some(self.0.remove(index).callback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_delay_waits_for_a_tick_and_fires_only_once() {
        let mut timers = ScriptTimers::default();
        timers.add(0., 10);
        timers.add(1., 20);
        assert_eq!(timers.advance(0.), None);
        assert_eq!(timers.advance(1.), Some(10));
        assert_eq!(timers.advance(0.5), None);
        assert_eq!(timers.advance(0.5), Some(20));
        assert_eq!(timers.advance(1.), None);
    }

    #[test]
    fn clearing_timers_discards_partly_elapsed_callbacks() {
        let mut timers = ScriptTimers::default();
        timers.add(1., 10);
        assert_eq!(timers.advance(0.5), None);
        timers.clear();
        timers.add(1., 20);
        assert_eq!(timers.advance(0.5), None);
        assert_eq!(timers.advance(0.5), Some(20));
    }
}
