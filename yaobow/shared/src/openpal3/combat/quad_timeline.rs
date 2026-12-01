use fileformats::pal3::effect::EffectTrack;

use super::effect_playback::{Phase, PlaybackError};

/// Ordered primitive updates; drawing is a separate backend.
#[derive(Debug)]
pub enum QuadEvent<'a> {
    AdvanceFrames {
        delta: f32,
        repeat_limit: i32,
    },
    Deform {
        slot: usize,
        track: &'a EffectTrack,
        /// Duration-clipped frame delta; authored negative durations can reverse it.
        delta: f32,
        start_time: f32,
    },
    /// Request a copy of the last-created primitive, or the template seed if
    /// that primitive was removed, even if older primitives remain active.
    Spawn {
        slot: usize,
    },
    Clear,
}

struct QuadTrack {
    track: EffectTrack,
    active: bool,
    aborted: bool,
    phases: [Phase; 4],
    starts: [f32; 4],
    spawn_consumed: bool,
    last_spawn: f32,
}

/// Native 0x4d2080/0x4d17d0 scheduling, independent of primitive math and draw.
/// A host must consume every event in order, even a spawn immediately followed
/// by clear.
pub struct QuadTimeline {
    tracks: [Option<QuadTrack>; 8],
    time: f32,
    repeat_limit: i32,
    finished: bool,
}

impl QuadTimeline {
    /// This is the object's clock, not the manager's spawn time. Fresh objects
    /// start at zero; reuse an existing timeline via reset to retain cached state.
    pub fn new(clock: f32) -> Result<Self, PlaybackError> {
        if !clock.is_finite() || clock < 0. {
            return Err(PlaybackError::InvalidClock);
        }
        Ok(Self {
            tracks: std::array::from_fn(|_| None),
            time: clock,
            repeat_limit: 0x00ff_ffff,
            finished: false,
        })
    }

    pub fn queue(&mut self, track: &EffectTrack) -> Result<usize, PlaybackError> {
        if self.finished {
            return Err(PlaybackError::Finished);
        }
        for index in [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15, 16, 17, 18, 19, 21, 23,
        ] {
            if !f32::from_bits(track.words[index]).is_finite() {
                return Err(PlaybackError::InvalidParameters);
            }
        }
        // Native admission changes this object-wide limit even on queue overflow.
        self.repeat_limit = track.words[20] as i32;
        let slot = self
            .tracks
            .iter()
            .position(|track| track.as_ref().is_none_or(|track| !track.active))
            .ok_or(PlaybackError::QueueFull)?;
        self.tracks[slot] = Some(QuadTrack {
            track: track.clone(),
            active: true,
            aborted: false,
            phases: [
                Phase::Playing,
                Phase::Waiting,
                Phase::Waiting,
                Phase::Waiting,
            ],
            starts: [self.time, 0., 0., 0.],
            spawn_consumed: false,
            last_spawn: 0.,
        });
        Ok(slot)
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// Native reset clears primitives and the end flag, not clocks, tracks or limits.
    /// Reseeding geometry/texture state is the primitive backend's responsibility.
    pub fn reset(&mut self, mut emit: impl FnMut(QuadEvent<'_>)) {
        self.finished = false;
        emit(QuadEvent::Clear);
    }

    pub fn abort(&mut self) {
        for track in self
            .tracks
            .iter_mut()
            .flatten()
            .filter(|track| track.active)
        {
            track.aborted = true;
        }
    }

    pub fn advance_with(
        &mut self,
        now: f32,
        mut emit: impl FnMut(QuadEvent<'_>),
    ) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.time {
            return Err(PlaybackError::InvalidClock);
        }
        let delta = now - self.time;
        self.time = now;
        if delta <= 0. || self.finished {
            return Ok(());
        }
        emit(QuadEvent::AdvanceFrames {
            delta,
            repeat_limit: self.repeat_limit,
        });
        for (slot, track) in self.tracks.iter_mut().enumerate() {
            let Some(track) = track.as_mut().filter(|track| track.active) else {
                continue;
            };
            let delay = f32::from_bits(track.track.words[18]);
            let duration = f32::from_bits(track.track.words[19]);
            for phase in 0..4 {
                if phase > 0 && track.phases[phase - 1] == Phase::Waiting {
                    break;
                }
                match track.phases[phase] {
                    Phase::Finished => {
                        if track.phases.iter().all(|phase| *phase == Phase::Finished) {
                            track.active = false;
                            break;
                        }
                        continue;
                    }
                    Phase::Waiting => {
                        let wait = if phase == 2 { delay } else { 0. };
                        let ready = if wait < 0. {
                            track.phases[phase - 1] == Phase::Finished
                        } else {
                            f64::from(now) - f64::from(track.starts[phase - 1]) > f64::from(wait)
                        };
                        if !ready {
                            continue;
                        }
                        track.phases[phase] = Phase::Playing;
                        track.starts[phase] = now;
                    }
                    Phase::Playing => {}
                }
                match phase {
                    2 => {
                        let elapsed = f64::from(now) - f64::from(track.starts[phase]);
                        let clipped_delta = if elapsed > f64::from(duration) {
                            (f64::from(delta) - (elapsed - f64::from(duration))) as f32
                        } else {
                            delta
                        };
                        emit(QuadEvent::Deform {
                            slot,
                            track: &track.track,
                            delta: clipped_delta,
                            start_time: track.starts[phase],
                        });
                    }
                    3 => {
                        if !track.spawn_consumed {
                            emit(QuadEvent::Spawn { slot });
                            track.spawn_consumed = true;
                            track.last_spawn = now;
                        }
                        if (track.track.words[22] >> 8) as u8 != 0 {
                            let interval = f32::from_bits(track.track.words[21]);
                            if f64::from(now) - f64::from(track.last_spawn) >= f64::from(interval) {
                                emit(QuadEvent::Spawn { slot });
                                track.last_spawn = now;
                            }
                        } else {
                            track.phases[phase] = Phase::Finished;
                        }
                    }
                    _ => {}
                }
                let duration = if phase >= 2 { duration } else { 0. };
                if track.aborted
                    || f64::from(now) - f64::from(track.starts[phase]) >= f64::from(duration)
                {
                    track.phases[phase] = Phase::Finished;
                }
            }
        }
        if self.tracks.iter().flatten().all(|track| !track.active) {
            emit(QuadEvent::Clear);
            self.finished = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn track(delay: f32, duration: f32, repeating: bool, interval: f32) -> EffectTrack {
        let mut words = [0; 31];
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        words[20] = 1;
        words[21] = interval.to_bits();
        words[22] = 1 | (u32::from(repeating) << 8);
        EffectTrack { words }
    }

    fn event(event: QuadEvent<'_>) -> Value {
        match event {
            QuadEvent::AdvanceFrames {
                delta,
                repeat_limit,
            } => {
                json!({"kind": "animate", "delta": delta.to_bits(), "repeat_limit": repeat_limit})
            }
            QuadEvent::Deform {
                slot,
                delta,
                start_time,
                ..
            } => json!({
                "kind": "deform", "slot": slot, "delta": delta.to_bits(),
                "start": start_time.to_bits(),
            }),
            QuadEvent::Spawn { slot } => json!({"kind": "spawn", "slot": slot}),
            QuadEvent::Clear => json!({"kind": "clear"}),
        }
    }

    fn advance(timeline: &mut QuadTimeline, now: f32) -> Vec<Value> {
        let mut events = Vec::new();
        timeline
            .advance_with(now, |run| events.push(event(run)))
            .unwrap();
        events
    }

    #[test]
    fn preparation_deformation_and_spawn_have_distinct_frame_boundaries() {
        let mut timeline = QuadTimeline::new(0.).unwrap();
        timeline.queue(&track(0., 0., false, 0.)).unwrap();
        assert!(advance(&mut timeline, 0.).is_empty());
        assert_eq!(advance(&mut timeline, 0.125).len(), 1);
        let events = advance(&mut timeline, 0.25);
        assert_eq!(events[1]["kind"], "deform");
        assert_eq!(events[1]["delta"], 0.125f32.to_bits());
        assert!(!timeline.finished());
        let events = advance(&mut timeline, 0.5);
        assert_eq!(events[1], json!({"kind": "spawn", "slot": 0}));
        assert!(!timeline.finished());
        let events = advance(&mut timeline, 0.75);
        assert_eq!(events[1], json!({"kind": "clear"}));
        assert!(timeline.finished());
        assert!(advance(&mut timeline, 1.).is_empty());
    }

    #[test]
    fn aborted_zero_interval_repetition_still_spawns_twice_before_completion() {
        let mut timeline = QuadTimeline::new(0.).unwrap();
        timeline.queue(&track(-1., 10., true, 0.)).unwrap();
        timeline.abort();
        let events = advance(&mut timeline, 0.125);
        assert_eq!(
            events
                .iter()
                .map(|event| event["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["animate", "deform"]
        );
        let events = advance(&mut timeline, 0.25);
        assert_eq!(events[1], json!({"kind": "spawn", "slot": 0}));
        assert_eq!(events[2], json!({"kind": "spawn", "slot": 0}));
        assert!(!timeline.finished());
        advance(&mut timeline, 0.5);
        assert!(timeline.finished());
    }

    #[test]
    fn deformation_clips_late_frames_but_preserves_the_initial_frame_delta() {
        for (duration, initial_delta) in [(-0.25, -0.125), (1., 0.125)] {
            let mut timeline = QuadTimeline::new(0.).unwrap();
            timeline.queue(&track(-1., duration, false, 0.)).unwrap();
            let events = advance(&mut timeline, 0.125);
            assert_eq!(events[1]["delta"], (initial_delta as f32).to_bits());
            let events = advance(&mut timeline, 2.);
            let deformation = events.iter().find(|event| event["kind"] == "deform");
            if duration > 0. {
                assert_eq!(deformation.unwrap()["delta"], 1.0f32.to_bits());
            } else {
                assert!(deformation.is_none());
            }
        }
    }

    #[test]
    fn invalid_admission_and_clock_are_atomic_but_full_queue_changes_repeat_limit() {
        let mut timeline = QuadTimeline::new(2.).unwrap();
        let valid = track(0., 1., true, 0.25);
        for index in [18, 19, 21, 23] {
            let mut invalid = valid.clone();
            invalid.words[index] = f32::NAN.to_bits();
            assert_eq!(
                timeline.queue(&invalid),
                Err(PlaybackError::InvalidParameters)
            );
        }
        assert!(timeline.tracks.iter().all(Option::is_none));
        for slot in 0..8 {
            assert_eq!(timeline.queue(&valid), Ok(slot));
        }
        let mut overflow = valid;
        overflow.words[20] = 123;
        assert_eq!(timeline.queue(&overflow), Err(PlaybackError::QueueFull));
        let mut events = Vec::new();
        for now in [1., f32::NAN, f32::INFINITY] {
            assert_eq!(
                timeline.advance_with(now, |run| events.push(event(run))),
                Err(PlaybackError::InvalidClock)
            );
        }
        assert!(events.is_empty());
        assert_eq!(advance(&mut timeline, 2.125)[0]["repeat_limit"], 123);
    }

    fn snapshot(timeline: &QuadTimeline) -> Value {
        let tracks: Vec<_> = timeline
            .tracks
            .iter()
            .flatten()
            .map(|track| {
                json!({
                    "active": track.active,
                    "phases": track.phases.map(|phase| phase as i32),
                    "starts": track.starts.map(f32::to_bits),
                    "spawn_consumed": track.spawn_consumed,
                    "last_spawn": track.last_spawn.to_bits(),
                })
            })
            .collect();
        json!({
            "clock": timeline.time.to_bits(), "repeat_limit": timeline.repeat_limit,
            "ended": timeline.finished(), "tracks": tracks,
        })
    }

    #[test]
    #[ignore = "requires PAL3_QUAD_TIMELINE_ORACLE"]
    fn original_authored_quad_schedules_abort_overflow_repetition_and_reset_match() {
        let path = std::env::var("PAL3_QUAD_TIMELINE_ORACLE").unwrap();
        let native: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for (case_index, case) in native["cases"].as_array().unwrap().iter().enumerate() {
            let mut timeline = QuadTimeline::new(0.).unwrap();
            for (frame_index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                let mut events = Vec::new();
                let action = &frame["action"];
                match action[0].as_str().unwrap() {
                    "queue" => {
                        let words =
                            std::array::from_fn(|word| action[1][word].as_u64().unwrap() as u32);
                        let slot = match timeline.queue(&EffectTrack { words }) {
                            Ok(slot) => slot as i64,
                            Err(PlaybackError::QueueFull) => -1,
                            Err(error) => panic!("unexpected admission error: {error:?}"),
                        };
                        assert_eq!(slot, frame["slot"].as_i64().unwrap());
                    }
                    "tick" => timeline
                        .advance_with(action[1].as_f64().unwrap() as f32, |run| {
                            events.push(event(run))
                        })
                        .unwrap(),
                    "abort" => timeline.abort(),
                    "reset" => timeline.reset(|run| events.push(event(run))),
                    _ => panic!("unknown native action"),
                }
                assert_eq!(
                    json!({"events": events, "state": snapshot(&timeline)}),
                    json!({"events": frame["events"], "state": frame["state"]}),
                    "native quad case {case_index}, frame {frame_index}"
                );
            }
        }
    }
}
