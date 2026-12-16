//! Clean-room PAL3 `CEffQuake` (`EffectKind::Quake`, `0x20e32b7e`) playback and
//! `CCBStage` camera-shake state.
//!
//! Verified against local original `PAL3unpacked.exe`:
//! - `CEffQuake` vtable `0x56fa88`
//! - `Init`: `0x4d33a0` (clears finished flag)
//! - `CallTask`: `0x4d33b0..0x4d35dc` (copies 31-word track; schedules `RunTask`
//!   with `delay = words[18]`, `duration = words[19]`)
//! - `RunTask`: `0x4d35e0..0x4d364f` (first run writes `words[0..3]` as
//!   `(amplitude, decay, frequency)` to `CCBStage+0x68ffc..0x69004`; completes
//!   when `now - started_at >= duration`)
//! - `CCBStage::Reset` (`0x50542d..0x50546e`) & `CCBStage::Render` (`0x505515..0x50559f`):
//!   initializes `(0.0, 1.0, 80.0)`, each frame if `amplitude > 0.0` decays
//!   `amplitude -= dt * decay` and temporarily offsets camera eye Y by
//!   `sin(total_time * frequency) * amplitude`.

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::effect_playback::PlaybackError;

const MAX_QUAKE_TRACKS: usize = 8;

/// Single camera-shake impulse written by `CEffQuake::RunTask` (`0x4d3603..0x4d362a`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuakeImpulse {
    pub amplitude: f32,
    pub decay: f32,
    pub frequency: f32,
}

/// Native `CCBStage` camera-shake state (`+0x68ffc..+0x69008`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageQuake {
    pub amplitude: f32,
    pub decay: f32,
    pub frequency: f32,
}

impl Default for StageQuake {
    fn default() -> Self {
        Self {
            amplitude: 0.0,
            decay: 1.0,
            frequency: 80.0,
        }
    }
}

impl StageQuake {
    pub fn trigger(&mut self, impulse: QuakeImpulse) {
        self.amplitude = impulse.amplitude;
        self.decay = impulse.decay;
        self.frequency = impulse.frequency;
    }

    /// Native `0x505515..0x50559f`: returns the temporary eye-Y offset for this frame.
    pub fn sample_y_offset(&mut self, dt: f32, total_time: f32) -> f32 {
        if self.amplitude > 0.0 {
            self.amplitude -= dt * self.decay;
            (total_time * self.frequency).sin() * self.amplitude
        } else {
            self.amplitude = 0.0;
            0.0
        }
    }

    pub fn active(&self) -> bool {
        self.amplitude > 0.0
    }
}

#[derive(Debug, Clone, Copy)]
struct QuakeTrack {
    impulse: QuakeImpulse,
    delay: f32,
    duration: f32,
}

impl QuakeTrack {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let amplitude = f32::from_bits(track.words[0]);
        let decay = f32::from_bits(track.words[1]);
        let frequency = f32::from_bits(track.words[2]);
        let delay = f32::from_bits(track.words[18]);
        let duration = f32::from_bits(track.words[19]);
        if !amplitude.is_finite()
            || !decay.is_finite()
            || !frequency.is_finite()
            || !delay.is_finite()
            || !duration.is_finite()
        {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            impulse: QuakeImpulse {
                amplitude,
                decay,
                frequency,
            },
            delay,
            duration,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TrackPhase {
    Waiting,
    Running { started_at: f32, triggered: bool },
    Finished,
}

#[derive(Debug, Clone, Copy)]
struct ActiveTrack {
    spec: QuakeTrack,
    scheduled_at: f32,
    phase: TrackPhase,
}

/// Live `CEffQuake` instance state.
pub struct QuakePlayback {
    tracks: Vec<ActiveTrack>,
    now: f32,
    finished: bool,
}

impl QuakePlayback {
    pub fn new(template: &EffectTemplate, now: f32) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Quake {
            return Err(PlaybackError::UnsupportedKind);
        }
        if !now.is_finite() {
            return Err(PlaybackError::InvalidClock);
        }
        Ok(Self {
            tracks: Vec::new(),
            now,
            finished: false,
        })
    }

    pub fn reset(&mut self, now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() {
            return Err(PlaybackError::InvalidClock);
        }
        self.tracks.clear();
        self.now = now;
        self.finished = false;
        Ok(())
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tracks.len() >= MAX_QUAKE_TRACKS {
            return Err(PlaybackError::InvalidParameters);
        }
        let spec = QuakeTrack::from_track(track)?;
        self.tracks.push(ActiveTrack {
            spec,
            scheduled_at: self.now,
            phase: TrackPhase::Waiting,
        });
        Ok(())
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// Advance to `now` and return the last `QuakeImpulse` triggered on this tick, if any.
    pub fn advance_to(&mut self, now: f32) -> Result<Option<QuakeImpulse>, PlaybackError> {
        if !now.is_finite() || now < self.now {
            return Err(PlaybackError::InvalidClock);
        }
        let dt = now - self.now;
        self.now = now;
        if dt <= 0.0 && !self.tracks.is_empty() {
            return Ok(None);
        }

        let mut emitted = None;
        for track in &mut self.tracks {
            match &mut track.phase {
                TrackPhase::Waiting => {
                    if track.spec.delay < 0.0 || (now - track.scheduled_at) > track.spec.delay {
                        emitted = Some(track.spec.impulse);
                        track.phase = if track.spec.duration <= 0.0 {
                            TrackPhase::Finished
                        } else {
                            TrackPhase::Running {
                                started_at: now,
                                triggered: true,
                            }
                        };
                    }
                }
                TrackPhase::Running {
                    started_at,
                    triggered,
                } => {
                    if !*triggered {
                        emitted = Some(track.spec.impulse);
                        *triggered = true;
                    }
                    if (now - *started_at) >= track.spec.duration {
                        track.phase = TrackPhase::Finished;
                    }
                }
                TrackPhase::Finished => {}
            }
        }

        if self
            .tracks
            .iter()
            .all(|track| matches!(track.phase, TrackPhase::Finished))
        {
            self.finished = true;
        }
        Ok(emitted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_template() -> EffectTemplate {
        EffectTemplate {
            id: 1,
            kind: EffectKind::Quake,
            name: "test_quake".to_string(),
            audio_prefix: None,
            resource_name: None,
            properties: [0; 28],
        }
    }

    fn test_track(
        amplitude: f32,
        decay: f32,
        frequency: f32,
        delay: f32,
        duration: f32,
    ) -> EffectTrack {
        let mut words = [0u32; 31];
        words[0] = amplitude.to_bits();
        words[1] = decay.to_bits();
        words[2] = frequency.to_bits();
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        EffectTrack { words }
    }

    #[test]
    fn quake_playback_emits_once_after_delay_and_finishes_after_duration() {
        let template = test_template();
        let mut pb = QuakePlayback::new(&template, 0.0).unwrap();
        pb.schedule(&test_track(10.0, 10.0, 90.0, 0.2, 0.5))
            .unwrap();

        assert_eq!(pb.advance_to(0.1).unwrap(), None);
        assert!(!pb.finished());

        let impulse = pb
            .advance_to(0.25)
            .unwrap()
            .expect("impulse fires after delay");
        assert_eq!(impulse.amplitude, 10.0);
        assert_eq!(impulse.decay, 10.0);
        assert_eq!(impulse.frequency, 90.0);
        assert!(!pb.finished());

        // Subsequent running ticks do not re-trigger the impulse.
        assert_eq!(pb.advance_to(0.5).unwrap(), None);
        assert!(!pb.finished());

        assert_eq!(pb.advance_to(0.8).unwrap(), None);
        assert!(pb.finished());
    }

    #[test]
    fn stage_quake_decays_amplitude_and_offsets_camera_y() {
        let mut stage = StageQuake::default();
        assert_eq!(stage.sample_y_offset(0.016, 1.0), 0.0);

        stage.trigger(QuakeImpulse {
            amplitude: 10.0,
            decay: 20.0,
            frequency: 90.0,
        });
        let y1 = stage.sample_y_offset(0.1, 0.5);
        assert!((stage.amplitude - 8.0).abs() < 1e-5);
        assert!((y1 - (0.5f32 * 90.0).sin() * 8.0).abs() < 1e-4);

        // Decays past zero, then clamps back to zero on the next tick.
        let _ = stage.sample_y_offset(0.5, 1.0);
        assert!(!stage.active());
        assert_eq!(stage.sample_y_offset(0.1, 1.1), 0.0);
        assert_eq!(stage.amplitude, 0.0);
    }
}
