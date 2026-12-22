use std::collections::VecDeque;

const DURATION: f32 = 2.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FadeKind {
    BlackOut,
    BlackIn,
    WhiteOut,
    WhiteIn,
}

impl FadeKind {
    fn sticky(self) -> bool {
        matches!(self, Self::BlackOut | Self::WhiteOut)
    }
}

#[derive(Clone, Copy, Debug)]
struct Effect {
    active: bool,
    elapsed: f32,
    hold: bool,
}

impl Effect {
    fn new(kind: FadeKind) -> Self {
        Self {
            active: true,
            elapsed: 0.,
            hold: kind == FadeKind::BlackIn,
        }
    }

    fn update(&mut self, delta_sec: f32, fast_forward: bool) {
        if fast_forward {
            self.hold = false;
            self.elapsed = DURATION;
            self.active = false;
        } else if self.hold {
            self.hold = false;
        } else {
            let sum = f64::from(self.elapsed) + f64::from(delta_sec);
            // The original compares the unspilled x87 sum, then stores f32.
            // At 2.5, precision64's half-ULP is 2^-63, not f64's half-ULP.
            let exceeds = sum > f64::from(DURATION)
                || (sum == f64::from(DURATION)
                    && self.elapsed.max(delta_sec) == DURATION
                    && f64::from(self.elapsed.min(delta_sec)) > 2_f64.powi(-63));
            self.elapsed = if exceeds { DURATION } else { sum as f32 };
            if exceeds {
                self.active = false;
            }
        }
    }
}

/// App-lived PAL3 effects; script commands borrow a component by kind.
#[derive(Debug)]
pub struct FadeController {
    effects: [Effect; 4],
    queue: VecDeque<FadeKind>,
}

impl Default for FadeController {
    fn default() -> Self {
        Self {
            effects: [
                Effect::new(FadeKind::BlackOut),
                Effect::new(FadeKind::BlackIn),
                Effect::new(FadeKind::WhiteOut),
                Effect::new(FadeKind::WhiteIn),
            ],
            queue: VecDeque::new(),
        }
    }
}

impl FadeController {
    pub(crate) fn has_pending_effects(&self) -> bool {
        !self.queue.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.queue.clear();
    }

    fn request(&mut self, kind: FadeKind) {
        self.effects[kind as usize] = Effect::new(kind);
        // Restart precedes this test: restarting the current sticky out
        // intentionally leaves its old queue entry, aliasing the new one.
        if self
            .queue
            .front()
            .is_some_and(|front| front.sticky() && !self.effects[*front as usize].active)
        {
            self.queue.pop_front();
        }
        self.queue.push_back(kind);
    }

    pub(crate) fn frame(
        &mut self,
        delta_sec: Option<f32>,
        draw: bool,
        fast_forward: bool,
    ) -> Option<f32> {
        let front = *self.queue.front()?;
        if let Some(delta_sec) = delta_sec {
            self.effects[front as usize].update(delta_sec, fast_forward);
        }
        if !draw {
            return None;
        }

        let effect = self.effects[front as usize];
        let progress = effect.elapsed / DURATION;
        let curtain = match front {
            FadeKind::BlackOut => progress,
            FadeKind::BlackIn => 1. - progress,
            FadeKind::WhiteOut => -progress,
            FadeKind::WhiteIn => -(1. - progress),
        };
        if !effect.active && !front.sticky() {
            self.queue.pop_front();
        }
        Some(curtain)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FadeWait {
    kind: FadeKind,
    issued: bool,
}

impl FadeWait {
    pub(crate) fn new(kind: FadeKind) -> Self {
        Self {
            kind,
            issued: false,
        }
    }

    pub(crate) fn poll(&mut self, controller: &mut FadeController) -> bool {
        if !self.issued {
            controller.request(self.kind);
            self.issued = true;
        }
        !controller.effects[self.kind as usize].active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_waits_alias_and_do_not_own_the_effect_clock() {
        let mut controller = FadeController::default();
        let mut first = FadeWait::new(FadeKind::BlackOut);
        let mut second = FadeWait::new(FadeKind::BlackOut);
        assert!(!first.poll(&mut controller));
        controller.frame(Some(0.5), true, false);
        assert!(!second.poll(&mut controller));
        assert_eq!(controller.effects[0].elapsed, 0.);
        assert!(!first.poll(&mut controller));
        assert_eq!(controller.effects[0].elapsed, 0.);
        drop(first);
        for _ in 0..6 {
            controller.frame(Some(0.5), true, false);
        }
        assert!(second.poll(&mut controller));
        assert_eq!(controller.queue.len(), 2);

        let mut restart = FadeWait::new(FadeKind::BlackOut);
        assert!(!restart.poll(&mut controller));
        assert!(!second.poll(&mut controller));
        assert_eq!(controller.queue.len(), 3);
    }

    #[test]
    fn sticky_out_keeps_an_already_queued_different_effect_pending() {
        let mut controller = FadeController::default();
        let mut out = FadeWait::new(FadeKind::BlackOut);
        let mut incoming = FadeWait::new(FadeKind::BlackIn);
        out.poll(&mut controller);
        incoming.poll(&mut controller);
        for _ in 0..20 {
            controller.frame(Some(0.5), true, false);
        }
        assert!(out.poll(&mut controller));
        assert!(!incoming.poll(&mut controller));
        assert_eq!(controller.effects[1].elapsed, 0.);

        let mut restart = FadeWait::new(FadeKind::BlackIn);
        restart.poll(&mut controller);
        assert_eq!(controller.queue, vec![FadeKind::BlackIn; 2]);
        for _ in 0..7 {
            controller.frame(Some(0.5), true, false);
        }
        assert!(incoming.poll(&mut controller));
        assert_eq!(controller.queue.len(), 1);
        controller.frame(Some(0.), true, false);
        assert!(controller.queue.is_empty());
    }

    #[test]
    fn timer_compares_before_rounding_and_black_in_holds_once() {
        let mut controller = FadeController::default();
        let mut wait = FadeWait::new(FadeKind::BlackIn);
        wait.poll(&mut controller);
        for _ in 0..6 {
            controller.frame(Some(0.5), true, false);
        }
        assert_eq!(controller.effects[1].elapsed, DURATION);
        assert!(!wait.poll(&mut controller));
        let half_ulp = 2_f32.powi(-63);
        controller.frame(Some(half_ulp), true, false);
        assert!(!wait.poll(&mut controller));
        controller.frame(Some(f32::from_bits(half_ulp.to_bits() + 1)), true, false);
        assert!(wait.poll(&mut controller));
        assert!(controller.queue.is_empty());
    }

    #[test]
    fn paused_render_and_combat_render_skip_have_different_clock_semantics() {
        let mut controller = FadeController::default();
        let mut wait = FadeWait::new(FadeKind::BlackIn);
        wait.poll(&mut controller);
        assert_eq!(controller.frame(None, true, true), Some(1.));
        assert!(controller.effects[1].hold);
        for _ in 0..7 {
            assert_eq!(controller.frame(Some(0.5), false, false), None);
        }
        assert!(wait.poll(&mut controller));
        assert_eq!(controller.queue.len(), 1);
        assert_eq!(controller.frame(None, true, false), Some(0.));
        assert!(controller.queue.is_empty());
    }

    #[test]
    fn clearing_the_owner_queue_does_not_cancel_or_reset_borrowed_components() {
        let mut controller = FadeController::default();
        let mut old = FadeWait::new(FadeKind::WhiteOut);
        old.poll(&mut controller);
        controller.frame(Some(0.5), true, false);
        controller.clear();
        for _ in 0..20 {
            assert_eq!(controller.frame(Some(0.5), true, false), None);
        }
        assert!(!old.poll(&mut controller));
        assert_eq!(controller.effects[2].elapsed, 0.5);
        let mut new = FadeWait::new(FadeKind::WhiteOut);
        new.poll(&mut controller);
        controller.frame(Some(0.), true, true);
        assert!(old.poll(&mut controller));
        assert!(new.poll(&mut controller));
        assert_eq!(controller.frame(None, true, false), Some(-1.));
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_FADE_ORACLE from the local original executable"]
    fn native_fade_oracle() {
        #[derive(serde::Deserialize)]
        struct Oracle {
            cases: Vec<Case>,
            timers: Vec<Timer>,
        }
        #[derive(serde::Deserialize)]
        struct Case {
            first: u16,
            second: Option<u16>,
            cancel: Option<String>,
            order: String,
            frames: Vec<Frame>,
        }
        #[derive(serde::Deserialize)]
        struct Frame {
            effects: std::collections::HashMap<u16, Snapshot>,
            queue: Vec<u16>,
            phases: Vec<String>,
        }
        #[derive(serde::Deserialize)]
        struct Snapshot {
            active: u8,
            elapsed: f32,
            hold: u8,
        }
        #[derive(serde::Deserialize)]
        struct Timer {
            elapsed: u32,
            delta: u32,
            active: bool,
            next_elapsed: u32,
        }
        fn kind(opcode: u16) -> FadeKind {
            match opcode {
                69 => FadeKind::BlackOut,
                70 => FadeKind::BlackIn,
                81 => FadeKind::WhiteOut,
                91 => FadeKind::WhiteIn,
                _ => panic!("unexpected fade {opcode}"),
            }
        }
        fn poll(waits: &mut [FadeWait], phases: &mut [String], controller: &mut FadeController) {
            for (wait, phase) in waits.iter_mut().zip(phases) {
                match phase.as_str() {
                    "waiting" if wait.poll(controller) => *phase = "retired".into(),
                    "retired" => *phase = "gone".into(),
                    _ => {}
                }
            }
        }
        let oracle: Oracle = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_FADE_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in oracle.cases {
            let mut controller = FadeController::default();
            let mut waits: Vec<_> = std::iter::once(case.first)
                .chain(case.second)
                .map(|opcode| FadeWait::new(kind(opcode)))
                .collect();
            for wait in &mut waits {
                assert!(!wait.poll(&mut controller));
                assert!(!wait.poll(&mut controller));
            }
            let mut phases = vec!["waiting".to_string(); waits.len()];
            if case.cancel.as_deref() == Some("issued") {
                waits.clear();
                phases.fill("gone".into());
            }
            for (index, frame) in case.frames.into_iter().enumerate() {
                if case.order == "script-first" {
                    poll(&mut waits, &mut phases, &mut controller);
                }
                controller.frame(Some(0.5), true, false);
                if case.order == "effect-first" {
                    poll(&mut waits, &mut phases, &mut controller);
                }
                if index == 0 {
                    match case.cancel.as_deref() {
                        Some("middle") => {
                            waits.clear();
                            phases.fill("gone".into());
                        }
                        Some("clear-owner") => controller.clear(),
                        _ => {}
                    }
                }
                assert_eq!(phases, frame.phases);
                assert_eq!(
                    controller.queue,
                    frame.queue.into_iter().map(kind).collect::<VecDeque<_>>()
                );
                for (opcode, expected) in frame.effects {
                    let actual = controller.effects[kind(opcode) as usize];
                    assert_eq!(actual.active, expected.active != 0);
                    assert_eq!(actual.elapsed.to_bits(), expected.elapsed.to_bits());
                    assert_eq!(actual.hold, expected.hold != 0);
                }
            }
        }
        for timer in oracle.timers {
            let mut effect = Effect {
                active: true,
                elapsed: f32::from_bits(timer.elapsed),
                hold: false,
            };
            effect.update(f32::from_bits(timer.delta), false);
            assert_eq!(effect.active, timer.active);
            assert_eq!(effect.elapsed.to_bits(), timer.next_elapsed);
        }
    }
}
