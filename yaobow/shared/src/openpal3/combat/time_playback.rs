//! Clean-room PAL3/PAL3A `CEffTime` (`EffectKind::Time`, `0x16455125`) playback.
//!
//! Recovered from `PAL3unpacked.exe` (`CEffTime` vtable `0x56fb34`:
//! `Update` `0x4d4fc0`, `CallTask` `0x4d51b0`, `RunTask` `0x4d53e0`,
//! `CBattle::SetTimeScale` `0x513600`).

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::effect_playback::PlaybackError;

const MAX_TASKS: usize = 32;
const MIN_TIME_SCALE: f32 = 0.0;
const MAX_TIME_SCALE: f32 = 20.0;

#[derive(Debug, Clone, Copy)]
struct TimeTask {
    delay: f32,
    duration: f32,
    initial_scale: f32,
    phase1_start: f32,
    phase1_rate: f32,
    phase2_start: f32,
    phase2_rate: f32,
    restore_on_finish: bool,
    apply_initial_scale: bool,
    elapsed: f32,
    started: bool,
    finished: bool,
}

impl TimeTask {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let w = &track.words;
        let f = |idx: usize| f32::from_bits(w[idx]);
        let initial_scale = f(0);
        let phase1_start = f(1);
        let phase1_rate = f(2);
        let phase2_start = f(3);
        let phase2_rate = f(8);
        let delay = f(18);
        let duration = f(19);
        let flags = w[22];
        let restore_on_finish = ((flags >> 8) & 0xff) != 0;
        let apply_initial_scale = ((flags >> 16) & 0xff) != 0;

        let all_finite = initial_scale.is_finite()
            && phase1_start.is_finite()
            && phase1_rate.is_finite()
            && phase2_start.is_finite()
            && phase2_rate.is_finite()
            && delay.is_finite()
            && duration.is_finite();
        if !all_finite || delay < 0.0 || duration < 0.0 {
            return Err(PlaybackError::InvalidParameters);
        }

        Ok(Self {
            delay,
            duration,
            initial_scale,
            phase1_start,
            phase1_rate,
            phase2_start,
            phase2_rate,
            restore_on_finish,
            apply_initial_scale,
            elapsed: 0.0,
            started: false,
            finished: false,
        })
    }
}

/// Runtime playback for `EffectKind::Time` (`CEffTime`).
///
/// Native `CEffTime::RunTask` (`0x4d53e0`) modulates the battle's global time
/// scale (`CBattle::SetTimeScale` `0x513600`), clamped to `[0.0, 20.0]`, and
/// optionally restores `1.0` when the task finishes.
pub struct TimePlayback {
    tasks: Vec<TimeTask>,
    clock: f32,
    age: f32,
}

impl TimePlayback {
    pub fn new(template: &EffectTemplate, now: f32) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Time {
            return Err(PlaybackError::UnsupportedKind);
        }
        if !now.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            tasks: Vec::new(),
            clock: now,
            age: 0.0,
        })
    }

    pub fn reset(&mut self, now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tasks.clear();
        self.clock = now;
        self.age = 0.0;
        Ok(())
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tasks.len() >= MAX_TASKS {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tasks.push(TimeTask::from_track(track)?);
        Ok(())
    }

    pub fn finished(&self) -> bool {
        self.tasks.iter().all(|task| task.finished)
    }

    pub fn advance_to(&mut self, now: f32, time_scale: &mut f32) -> Result<(), PlaybackError> {
        if !now.is_finite() || now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        let dt = now - self.clock;
        self.clock = now;
        self.age += dt;

        for task in &mut self.tasks {
            if task.finished {
                continue;
            }
            if !task.started {
                if self.age < task.delay {
                    continue;
                }
                task.started = true;
                if task.apply_initial_scale {
                    *time_scale = task.initial_scale.clamp(MIN_TIME_SCALE, MAX_TIME_SCALE);
                }
            }

            let step_dt = if task.duration > 0.0 {
                let remaining = (task.duration - task.elapsed).max(0.0);
                dt.min(remaining)
            } else {
                0.0
            };
            task.elapsed += step_dt;

            if task.elapsed > task.phase1_start {
                *time_scale = (*time_scale + step_dt * task.phase1_rate)
                    .clamp(MIN_TIME_SCALE, MAX_TIME_SCALE);
            }
            if task.elapsed > task.phase2_start {
                *time_scale = (*time_scale + step_dt * task.phase2_rate)
                    .clamp(MIN_TIME_SCALE, MAX_TIME_SCALE);
            }

            if task.elapsed >= task.duration {
                if task.restore_on_finish {
                    *time_scale = 1.0;
                }
                task.finished = true;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_template() -> EffectTemplate {
        EffectTemplate {
            id: 1,
            kind: EffectKind::Time,
            name: "test_time".to_string(),
            audio_prefix: None,
            resource_name: None,
            properties: [0u32; 28],
        }
    }

    #[test]
    fn applies_initial_scale_ramps_and_restores_on_finish() {
        let mut playback = TimePlayback::new(&sample_template(), 0.0).unwrap();
        let mut words = [0u32; 31];
        words[0] = 0.25f32.to_bits(); // initial_scale
        words[1] = 0.1f32.to_bits(); // phase1_start
        words[2] = 1.0f32.to_bits(); // phase1_rate
        words[18] = 0.0f32.to_bits(); // delay
        words[19] = 0.5f32.to_bits(); // duration
        words[22] = (1 << 8) | (1 << 16); // restore_on_finish + apply_initial_scale
        playback.schedule(&EffectTrack { words }).unwrap();

        let mut scale = 1.0;
        playback.advance_to(0.05, &mut scale).unwrap();
        assert!((scale - 0.25).abs() < 1e-5);
        assert!(!playback.finished());

        playback.advance_to(0.25, &mut scale).unwrap();
        assert!((scale - 0.45).abs() < 1e-5);

        playback.advance_to(0.6, &mut scale).unwrap();
        assert!((scale - 1.0).abs() < 1e-5);
        assert!(playback.finished());
    }
}
