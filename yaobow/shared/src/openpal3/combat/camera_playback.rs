//! Clean-room PAL3/PAL3A `CEffCamera` (`EffectKind::Camera`, `0x2947377a`) playback
//! and live `CCBStageCam` (`flexcam.dat`) group player.
//!
//! Verified against local original `PAL3unpacked.exe`:
//! - `CEffCamera` vtable `0x56f774`
//! - `CreateTask`: `0x4c3570..0x4c3767`
//! - `CallTask`: `0x4c3770..0x4c399c` (copies 31-word track; schedules `RunTask`
//!   at `0x4c39a0` with `delay = words[18]`, `duration = words[19]`)
//! - `RunTask`: `0x4c39a0..0x4c3a89`:
//!   - first run calls `CCBStageCam::StopCam` (`0x505800`), then if `words[0] > 0.0`
//!     converts via `fistp` and calls `CCBStageCam::RunCam(group_id)` (`0x505770`)
//!   - forced end (`+0x42 == 1`) calls `StopCam` if `words[0] > 0.0` and finishes
//!   - natural end (`now - started_at >= duration`) finishes without calling `StopCam`

use anyhow::Result;
use fileformats::pal3::camera::CameraTrack;
use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};
use radiance::scene::Camera;

use super::camera::{CameraPose, configure_projection};
use super::effect_playback::PlaybackError;

const MAX_CAMERA_TRACKS: usize = 32;

/// Command emitted by `CEffCamera::RunTask` (`0x4c39a0..0x4c3a69`) to `CCBStageCam`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectCameraCommand {
    /// `CCBStageCam::StopCam` (`0x505800`).
    Stop,
    /// `CCBStageCam::StopCam` (`0x505800`) followed by `CCBStageCam::RunCam(group_id)` (`0x505770`).
    Run(usize),
}

#[derive(Debug, Clone, Copy)]
struct CameraEffectTrack {
    cam_id_f: f32,
    delay: f32,
    duration: f32,
}

impl CameraEffectTrack {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let cam_id_f = f32::from_bits(track.words[0]);
        let delay = f32::from_bits(track.words[18]);
        let duration = f32::from_bits(track.words[19]);
        if !cam_id_f.is_finite() || !delay.is_finite() || !duration.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            cam_id_f,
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
    spec: CameraEffectTrack,
    scheduled_at: f32,
    phase: TrackPhase,
}

/// Live `CEffCamera` instance state.
#[derive(Debug, Clone)]
pub struct CameraPlayback {
    tracks: Vec<ActiveTrack>,
    clock: f32,
}

impl CameraPlayback {
    pub fn new(template: &EffectTemplate, now: f32) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Camera {
            return Err(PlaybackError::UnsupportedKind);
        }
        if !now.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            tracks: Vec::new(),
            clock: now,
        })
    }

    pub fn reset(&mut self, now: f32) -> Result<(), PlaybackError> {
        if !now.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tracks.clear();
        self.clock = now;
        Ok(())
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        if self.tracks.len() >= MAX_CAMERA_TRACKS {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tracks.push(ActiveTrack {
            spec: CameraEffectTrack::from_track(track)?,
            scheduled_at: self.clock,
            phase: TrackPhase::Waiting,
        });
        Ok(())
    }

    pub fn finished(&self) -> bool {
        self.tracks
            .iter()
            .all(|track| track.phase == TrackPhase::Finished)
    }

    pub fn force_end(&mut self) -> Option<EffectCameraCommand> {
        let mut command = None;
        for track in &mut self.tracks {
            if matches!(track.phase, TrackPhase::Running { .. }) && track.spec.cam_id_f > 0.0 {
                command = Some(EffectCameraCommand::Stop);
            }
            track.phase = TrackPhase::Finished;
        }
        command
    }

    pub fn advance_to(&mut self, now: f32) -> Result<Option<EffectCameraCommand>, PlaybackError> {
        if !now.is_finite() || now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        self.clock = now;
        let mut emitted = None;
        for track in &mut self.tracks {
            if track.phase == TrackPhase::Waiting {
                let elapsed = now - track.scheduled_at;
                if track.spec.delay < 0.0 || elapsed > track.spec.delay {
                    track.phase = TrackPhase::Running {
                        started_at: now,
                        triggered: false,
                    };
                }
            }
            if let TrackPhase::Running {
                started_at,
                triggered,
            } = &mut track.phase
            {
                if !*triggered {
                    *triggered = true;
                    emitted = if track.spec.cam_id_f > 0.0 {
                        Some(EffectCameraCommand::Run(
                            track.spec.cam_id_f.round() as usize
                        ))
                    } else {
                        Some(EffectCameraCommand::Stop)
                    };
                }
                if now - *started_at >= track.spec.duration {
                    track.phase = TrackPhase::Finished;
                }
            }
        }
        Ok(emitted)
    }
}

/// Live `CCBStageCam` (`0x505770`/`0x505800`) group player driven by `CEffCamera`.
#[derive(Debug, Default)]
pub struct EffectCameraPlayer {
    tracks: Vec<CameraTrack>,
    index: usize,
    track_started_at: f32,
    running: bool,
    suppresses_spell_names: Option<bool>,
}

impl EffectCameraPlayer {
    pub fn start(&mut self, mut tracks: Vec<CameraTrack>, now: f32) {
        if tracks.is_empty() || !now.is_finite() {
            self.stop();
            return;
        }
        for track in &mut tracks {
            // Native 0x506f8c: wrap start yaw by one turn according to sign(end - start).
            if track.flags[9] != 0 {
                let delta = track.end[3] - track.start[3];
                if delta > 0.0 {
                    track.start[3] += std::f32::consts::TAU;
                } else if delta < 0.0 {
                    track.start[3] -= std::f32::consts::TAU;
                }
                track.flags[9] = 0;
            }
        }
        self.suppresses_spell_names = Some(tracks[0].flags[12] != 0);
        self.tracks = tracks;
        self.index = 0;
        self.track_started_at = now;
        self.running = true;
    }

    pub fn stop(&mut self) {
        self.running = false;
        self.tracks.clear();
        self.index = 0;
    }

    pub fn active(&self) -> bool {
        self.running
    }

    /// Native `0x5061a0` publishes `record+64` (`flags[12] != 0`); completion does not clear it.
    pub fn suppresses_spell_names(&self) -> Option<bool> {
        self.suppresses_spell_names
    }

    pub fn update_camera(&mut self, camera: &mut Camera, now: f32) -> Result<bool> {
        if !self.running || self.tracks.is_empty() {
            return Ok(false);
        }
        let aspect = camera.aspect();
        if !aspect.is_finite() || aspect <= 0.0 {
            return Ok(false);
        }
        loop {
            let track = self.tracks[self.index];
            self.suppresses_spell_names = Some(track.flags[12] != 0);
            let elapsed = (now - self.track_started_at).max(0.0);
            let fraction = if track.duration > 0.0 {
                (elapsed / track.duration).min(1.0)
            } else {
                1.0
            };
            let values: [f32; 6] = if track.duration <= 0.0 {
                track.end
            } else {
                std::array::from_fn(|i| track.start[i] + (track.end[i] - track.start[i]) * fraction)
            };
            if values.iter().all(|v| v.is_finite()) {
                CameraPose { values }.apply(camera)?;
                configure_projection(camera, aspect)?;
            }
            if fraction >= 1.0 {
                if self.index + 1 < self.tracks.len() {
                    self.track_started_at += track.duration.max(0.0);
                    self.index += 1;
                    continue;
                }
                self.running = false;
                return Ok(true);
            }
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera_template() -> EffectTemplate {
        EffectTemplate {
            id: 7,
            kind: EffectKind::Camera,
            name: "cam".into(),
            audio_prefix: None,
            resource_name: None,
            properties: [0; 28],
        }
    }

    fn camera_track(cam_id: f32, delay: f32, duration: f32) -> EffectTrack {
        let mut words = [0u32; 31];
        words[0] = cam_id.to_bits();
        words[18] = delay.to_bits();
        words[19] = duration.to_bits();
        EffectTrack { words }
    }

    #[test]
    fn camera_playback_emits_run_stop_and_force_end_commands() {
        let mut playback = CameraPlayback::new(&camera_template(), 1.0).unwrap();
        playback.schedule(&camera_track(12.0, 0.25, 0.5)).unwrap();

        assert_eq!(playback.advance_to(1.25).unwrap(), None);
        assert!(!playback.finished());
        assert_eq!(
            playback.advance_to(1.30).unwrap(),
            Some(EffectCameraCommand::Run(12))
        );
        // Subsequent ticks while running do not re-emit Run.
        assert_eq!(playback.advance_to(1.50).unwrap(), None);
        // Natural completion finishes without emitting Stop (0x4c3a6a..0x4c3a81).
        assert_eq!(playback.advance_to(1.85).unwrap(), None);
        assert!(playback.finished());

        // cam_id <= 0 emits Stop on start.
        playback.reset(2.0).unwrap();
        playback.schedule(&camera_track(0.0, 0.0, 0.2)).unwrap();
        assert_eq!(
            playback.advance_to(2.01).unwrap(),
            Some(EffectCameraCommand::Stop)
        );

        // force_end emits Stop when a positive cam_id track is running.
        playback.reset(3.0).unwrap();
        playback.schedule(&camera_track(5.0, 0.0, 2.0)).unwrap();
        assert_eq!(
            playback.advance_to(3.01).unwrap(),
            Some(EffectCameraCommand::Run(5))
        );
        assert_eq!(playback.force_end(), Some(EffectCameraCommand::Stop));
        assert!(playback.finished());
    }

    #[test]
    fn effect_camera_player_advances_multi_track_groups_and_wraps_yaw() {
        let mut t0 = CameraTrack {
            duration: 1.0,
            start: [0.0, 10.0, 20.0, 0.0, 0.0, 0.0],
            end: [100.0, 10.0, 20.0, 1.0, 0.0, 0.0],
            flags: [0; 16],
            acceleration: [0.0; 4],
        };
        t0.flags[9] = 1;
        t0.flags[12] = 1;
        let t1 = CameraTrack {
            duration: 0.5,
            start: [100.0, 10.0, 20.0, 1.0, 0.0, 0.0],
            end: [200.0, 30.0, 40.0, 2.0, 0.0, 0.0],
            flags: [0; 16],
            acceleration: [0.0; 4],
        };

        let mut camera = Camera::new_with_params(50f32.to_radians(), 4.0 / 3.0, 50.0, 6000.0);
        let mut player = EffectCameraPlayer::default();
        player.start(vec![t0, t1], 10.0);
        assert!(player.active());
        assert_eq!(player.suppresses_spell_names(), Some(true));

        assert!(!player.update_camera(&mut camera, 10.5).unwrap());
        assert!(player.active());
        assert!(!player.update_camera(&mut camera, 11.25).unwrap());
        assert_eq!(player.suppresses_spell_names(), Some(false));
        assert!(player.update_camera(&mut camera, 11.5).unwrap());
        assert!(!player.active());
    }
}
