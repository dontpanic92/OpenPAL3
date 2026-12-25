use radiance::components::mesh::event::AnimationEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScriptActionPhase {
    Playing,
    Held,
    Continuing,
    Finished,
}

#[derive(Debug)]
pub(super) struct ScriptAction {
    pub playback: Option<u64>,
    pub repeat: i32,
    pub duration: f32,
    pub elapsed: f32,
    pub completed: i32,
    pub phase: ScriptActionPhase,
}

impl ScriptAction {
    pub fn new(repeat: i32, duration: f32) -> Self {
        Self {
            playback: None,
            repeat,
            duration: duration.min(10.),
            elapsed: 0.,
            completed: 0,
            phase: ScriptActionPhase::Playing,
        }
    }

    pub fn waits(repeat: i32) -> bool {
        repeat > 0 || repeat == -2
    }

    pub fn busy(&self) -> bool {
        self.phase == ScriptActionPhase::Continuing
            || (self.phase == ScriptActionPhase::Playing && self.repeat != -1)
    }

    pub fn resume(&mut self) {
        self.elapsed = 0.;
        self.phase = ScriptActionPhase::Continuing;
    }

    pub fn advance(&mut self, delta: f32, mut pop: impl FnMut() -> Option<AnimationEvent>) {
        match self.phase {
            ScriptActionPhase::Playing if self.repeat == -1 => {
                while let Some(event) = pop() {
                    if event.name == "over" {
                        break;
                    }
                }
            }
            ScriptActionPhase::Playing if self.repeat == -2 => {
                if let Some(event) = pop() {
                    self.phase = match event.name.as_str() {
                        "hold" => ScriptActionPhase::Held,
                        "over" => ScriptActionPhase::Finished,
                        _ => ScriptActionPhase::Playing,
                    };
                }
            }
            ScriptActionPhase::Playing => {
                let elapsed = self.elapsed as f64 + delta as f64;
                self.elapsed = elapsed as f32;
                // Native 415e12 counts at most one boundary per world tick
                // and compares/subtracts before spilling the x87 sum to f32.
                if elapsed >= self.duration as f64 {
                    self.elapsed = (elapsed - self.duration as f64) as f32;
                    self.completed = self.completed.wrapping_add(1);
                    if self.completed >= self.repeat {
                        self.phase = ScriptActionPhase::Finished;
                    }
                }
            }
            ScriptActionPhase::Continuing => {
                self.elapsed += delta;
                let mut over = false;
                while let Some(event) = pop() {
                    if event.name == "over" {
                        over = true;
                        break;
                    }
                }
                if over || self.elapsed > 10. {
                    self.phase = ScriptActionPhase::Finished;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_clock_keeps_overshoot_but_counts_only_one_boundary_per_tick() {
        let mut action = ScriptAction::new(3, 0.5);
        action.advance(1.5, || None);
        assert!(action.busy());
        assert_eq!((action.completed, action.elapsed), (1, 1.));
        action.advance(0., || None);
        assert!(action.busy());
        action.advance(0., || None);
        assert!(!action.busy());
    }

    #[test]
    fn resumed_hold_waits_until_over_or_strict_timeout() {
        let mut action = ScriptAction::new(-2, 1.);
        action.advance(0., || Some(AnimationEvent::new("hold".into(), 0.)));
        assert!(!action.busy());
        action.resume();
        action.advance(10., || None);
        assert!(action.busy());
        action.advance(f32::EPSILON * 8., || None);
        assert!(!action.busy());
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_ROLE_ACTIONS_ORACLE; original handlers/world action clocks"]
    fn action_clocks_and_request_policy_match_original_role_controls() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_ROLE_ACTIONS_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for request in native["requests"].as_array().unwrap() {
            let count = request["count"].as_i64().unwrap() as i32;
            assert_eq!(
                request["present"].as_bool().unwrap() && ScriptAction::waits(count),
                request["waits"].as_bool().unwrap(),
                "{request}"
            );
        }
        let check = |action: &ScriptAction, snapshot: &serde_json::Value| {
            assert_eq!(
                action.duration.to_bits() as u64,
                snapshot["duration"].as_u64().unwrap()
            );
            assert_eq!(
                action.elapsed.to_bits() as u64,
                snapshot["elapsed"].as_u64().unwrap()
            );
            assert_eq!(
                action.completed as i64,
                snapshot["completed"].as_i64().unwrap()
            );
            assert_eq!(action.busy(), snapshot["busy"].as_bool().unwrap());
        };
        for case in native["timers"].as_array().unwrap() {
            let mut action = ScriptAction::new(
                case["count"].as_i64().unwrap() as i32,
                (case["length"].as_u64().unwrap() as f64 / 4800.) as f32,
            );
            let snapshots = case["snapshots"].as_array().unwrap();
            check(&action, &snapshots[0]);
            for snapshot in &snapshots[1..] {
                action.advance(
                    f32::from_bits(case["delta"].as_u64().unwrap() as u32),
                    || None,
                );
                check(&action, snapshot);
            }
        }
        for case in native["holds"].as_array().unwrap() {
            let mut action = ScriptAction::new(-2, 1.);
            let mut events: std::collections::VecDeque<_> = case["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| event[0] == 1)
                .map(|event| AnimationEvent::new(event[1].as_str().unwrap().into(), 0.))
                .collect();
            for snapshot in &case["snapshots"].as_array().unwrap()[1..] {
                action.advance(0.125, || events.pop_front());
                assert_eq!(action.busy(), snapshot["busy"].as_bool().unwrap(), "{case}");
                assert_eq!(
                    action.phase == ScriptActionPhase::Held,
                    snapshot["held"] == 1
                );
            }
        }
        for case in native["resumes"].as_array().unwrap() {
            let mut action = ScriptAction::new(-2, 1.);
            action.advance(0., || Some(AnimationEvent::new("hold".into(), 0.)));
            action.resume();
            let mut over = case["over"].as_bool().unwrap();
            for (delta, snapshot) in case["deltas"]
                .as_array()
                .unwrap()
                .iter()
                .zip(&case["snapshots"].as_array().unwrap()[1..])
            {
                action.advance(f32::from_bits(delta.as_u64().unwrap() as u32), || {
                    std::mem::take(&mut over).then(|| AnimationEvent::new("over".into(), 0.))
                });
                assert_eq!(action.busy(), snapshot["busy"].as_bool().unwrap(), "{case}");
                assert_eq!(
                    action.elapsed.to_bits() as u64,
                    snapshot["elapsed"].as_u64().unwrap()
                );
            }
        }
    }
}
