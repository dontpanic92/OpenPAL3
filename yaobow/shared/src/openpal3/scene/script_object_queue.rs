use anyhow::{Result, bail, ensure};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScriptObjectTask {
    Footprint(u32),
    PassState(u32),
    Activity(u32),
    Wait { duration: f32, elapsed: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptObjectEvent {
    Footprint(u32),
    PassState(u8),
    Activity(u8),
}

/// Verified object-task records only, not enqueue provenance or world scheduling.
#[derive(Debug, Default)]
pub struct ScriptObjectQueue {
    tasks: VecDeque<ScriptObjectTask>,
}

impl ScriptObjectQueue {
    pub fn push(&mut self, task: ScriptObjectTask) -> Result<()> {
        if let ScriptObjectTask::Wait { duration, elapsed } = task {
            ensure!(
                duration.is_finite() && duration >= 0. && elapsed.is_finite() && elapsed >= 0.,
                "Unverified PAL3 object wait clock"
            );
        }
        self.tasks.push_back(task);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Native 423880 destructor cancellation: drops all queued records without emitting events.
    pub fn clear(&mut self) {
        self.tasks.clear();
    }

    /// Native 42ebe0 drains immediate records, but even a zero-length wait stops it.
    pub fn drain(&mut self, mut apply: impl FnMut(ScriptObjectEvent) -> Result<()>) -> Result<()> {
        while let Some(task) = self.tasks.front() {
            let event = match *task {
                ScriptObjectTask::Footprint(value) => ScriptObjectEvent::Footprint(value),
                ScriptObjectTask::PassState(value) => ScriptObjectEvent::PassState(value as u8),
                ScriptObjectTask::Activity(value) => ScriptObjectEvent::Activity(value as u8),
                ScriptObjectTask::Wait { .. } => break,
            };
            apply(event)?;
            self.tasks.pop_front();
        }
        Ok(())
    }

    /// Native 42f460 advances one wait, discards overshoot, then resumes 42ebe0.
    pub fn advance_wait(
        &mut self,
        delta_sec: f32,
        apply: impl FnMut(ScriptObjectEvent) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            delta_sec.is_finite() && delta_sec >= 0.,
            "Unverified PAL3 object queue delta"
        );
        let Some(task) = self.tasks.front_mut() else {
            return Ok(());
        };
        let ScriptObjectTask::Wait { duration, elapsed } = task else {
            bail!("PAL3 object queue must be drained before advancing its wait");
        };
        let sum = f64::from(*elapsed) + f64::from(delta_sec);
        *elapsed = sum as f32;
        // The original compares the unspilled sum, not its stored f32 copy.
        if sum >= f64::from(*duration) {
            self.tasks.pop_front();
            self.drain(apply)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_waits_and_overshoot_preserve_update_boundaries() {
        let mut queue = ScriptObjectQueue::default();
        for task in [
            ScriptObjectTask::Wait {
                duration: 0.,
                elapsed: 0.,
            },
            ScriptObjectTask::PassState(256),
            ScriptObjectTask::Activity(255),
            ScriptObjectTask::Wait {
                duration: 1.,
                elapsed: 0.,
            },
            ScriptObjectTask::Footprint(1),
        ] {
            queue.push(task).unwrap();
        }
        let mut events = vec![];
        queue
            .drain(|event| {
                events.push(event);
                Ok(())
            })
            .unwrap();
        assert!(events.is_empty());
        queue
            .advance_wait(10., |event| {
                events.push(event);
                Ok(())
            })
            .unwrap();
        assert_eq!(
            events,
            [
                ScriptObjectEvent::PassState(0),
                ScriptObjectEvent::Activity(255)
            ]
        );
        assert_eq!(
            queue.tasks.front(),
            Some(&ScriptObjectTask::Wait {
                duration: 1.,
                elapsed: 0.
            })
        );
        queue
            .advance_wait(1., |event| {
                events.push(event);
                Ok(())
            })
            .unwrap();
        assert_eq!(events.last(), Some(&ScriptObjectEvent::Footprint(1)));
        assert!(queue.is_empty());
    }

    #[test]
    fn wait_completion_compares_before_rounding_the_stored_clock() {
        let mut queue = ScriptObjectQueue::default();
        queue
            .push(ScriptObjectTask::Wait {
                duration: 1.,
                elapsed: f32::from_bits(0x3f7fffff),
            })
            .unwrap();
        queue.push(ScriptObjectTask::PassState(1)).unwrap();
        let mut events = vec![];
        queue
            .advance_wait(f32::from_bits(0x33000000), |event| {
                events.push(event);
                Ok(())
            })
            .unwrap();
        assert!(events.is_empty());
        assert_eq!(
            queue.tasks.front(),
            Some(&ScriptObjectTask::Wait {
                duration: 1.,
                elapsed: 1.
            })
        );
        queue
            .advance_wait(0., |event| {
                events.push(event);
                Ok(())
            })
            .unwrap();
        assert_eq!(events, [ScriptObjectEvent::PassState(1)]);
    }

    #[test]
    fn invalid_clocks_and_undrained_records_do_not_advance_the_queue() {
        let mut queue = ScriptObjectQueue::default();
        queue.push(ScriptObjectTask::PassState(1)).unwrap();
        assert!(
            queue
                .advance_wait(1., |_| panic!("undrained event"))
                .is_err()
        );
        assert!(
            queue
                .push(ScriptObjectTask::Wait {
                    duration: f32::NAN,
                    elapsed: 0.,
                })
                .is_err()
        );
        let mut events = vec![];
        queue
            .drain(|event| {
                events.push(event);
                Ok(())
            })
            .unwrap();
        assert_eq!(events, [ScriptObjectEvent::PassState(1)]);
        queue
            .push(ScriptObjectTask::Wait {
                duration: 1.,
                elapsed: 0.,
            })
            .unwrap();
        for delta in [-1., f32::INFINITY] {
            assert!(
                queue
                    .advance_wait(delta, |_| panic!("invalid clock event"))
                    .is_err()
            );
        }
        assert_eq!(
            queue.tasks.front(),
            Some(&ScriptObjectTask::Wait {
                duration: 1.,
                elapsed: 0.,
            })
        );
    }

    #[test]
    #[ignore = "requires PAL3_SCRIPT_OBJECT_TIMER_ORACLE from local original object queue timing"]
    fn object_queue_timing_matches_original() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SCRIPT_OBJECT_TIMER_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let mut queue = ScriptObjectQueue::default();
            for input in case["tasks"].as_array().unwrap() {
                let value = input["value"].as_u64().unwrap() as u32;
                let task = match input["kind"].as_u64().unwrap() {
                    9 => ScriptObjectTask::Footprint(value),
                    10 => ScriptObjectTask::PassState(value),
                    17 => ScriptObjectTask::Activity(value),
                    20 => ScriptObjectTask::Wait {
                        duration: f32::from_bits(input["duration"].as_u64().unwrap() as u32),
                        elapsed: f32::from_bits(input["elapsed"].as_u64().unwrap() as u32),
                    },
                    kind => panic!("Unverified queue task {kind}"),
                };
                queue.push(task).unwrap();
            }
            let mut events = vec![];
            let mut active = case["active"].as_u64().unwrap() as u8;
            let mut pass_state = case["pass_state"].as_u64().unwrap() as u8;
            for frame in case["frames"].as_array().unwrap() {
                let mut apply = |event| {
                    let (kind, value) = match event {
                        ScriptObjectEvent::Footprint(value) => (9, value),
                        ScriptObjectEvent::PassState(value) => {
                            pass_state = value;
                            (10, u32::from(value))
                        }
                        ScriptObjectEvent::Activity(value) => {
                            active = value;
                            (17, u32::from(value))
                        }
                    };
                    events.push(serde_json::json!([kind, value]));
                    Ok(())
                };
                if frame["delta"].is_null() {
                    queue.drain(&mut apply).unwrap();
                } else {
                    queue
                        .advance_wait(
                            f32::from_bits(frame["delta"].as_u64().unwrap() as u32),
                            &mut apply,
                        )
                        .unwrap();
                }
                assert_eq!(serde_json::json!(events), frame["events"]);
                assert_eq!(
                    queue.tasks.len(),
                    frame["remaining"].as_u64().unwrap() as usize
                );
                assert_eq!(frame["active"], active);
                assert_eq!(frame["pass_state"], pass_state);
                if let Some(ScriptObjectTask::Wait { elapsed, .. }) = queue.tasks.front() {
                    assert_eq!(frame["elapsed"], elapsed.to_bits());
                } else {
                    assert!(frame["elapsed"].is_null());
                }
            }
        }
    }
}
