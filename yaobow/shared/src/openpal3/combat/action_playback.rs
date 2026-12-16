//! Clean-room PAL3/PAL3A `CEffAction` (`EffectKind::Action`, `0x993b8f14`) playback.
//!
//! Verified against local original `PAL3unpacked.exe`:
//! - `CEffAction` vtable `0x56f5e4`
//! - `CreateTask` (`0x4c0920..0x4c09d3`): preloads `z%02d` (`0x5dbec4`) via
//!   `CCBRole::0x50acf0` when `0 <= role_slot < 11` and `action_id > 0`
//! - `CallTask` (`0x4c09e0..0x4c0c0c`): copies 31-word track; schedules `RunTask`
//!   at `0x4c0c10` with `delay = words[18]`, `duration = words[19]`
//! - `RunTask` (`0x4c0c10..0x4c1229`):
//!   - first run (`+0x41 == 0`): sets actor effect-control flag (`+0x17c = 1`),
//!     starts one-shot `z%02d` via `0x50ac50`, sets weapon trail length via
//!     `0x50aa60`, and captures start position if `use_target > 0.0`
//!   - per tick (`0 <= role_slot < 11`):
//!     - if `use_target <= 0.0`: `pos += vel * clamped_dt`
//!     - else: lerps `start_pos -> target` by `elapsed / duration` (snaps to
//!       `target` when `duration - elapsed <= 0.0`)
//!     - if `always_face_motion` (`byte [ebx+0x71] != 0`) and position changed:
//!       faces motion direction via `acos(dir.z)` + `x < 0` wrap * `57.29578`
//!     - if `alpha_speed != 0.0`: adds `alpha_speed * clamped_dt`, clamped to `[0, 1]`
//!   - completion (`+0x42 == 1` or `elapsed >= duration`): if `final_facing > 0.0`,
//!     sets actor yaw to `final_facing` degrees, resets trail length, marks finished.

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::effect_playback::PlaybackError;

const MAX_ACTION_TRACKS: usize = 32;
const ACTOR_SLOT_LIMIT: i32 = 11;

/// Position update mode emitted by `CEffAction::RunTask` (`0x4c0e33..0x4c0f60`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ActionPositionStep {
    /// Integrate native position by `(dx, dy, dz)` (`use_target <= 0.0`).
    Integrate([f32; 3]),
    /// Interpolate from captured start position to `target` with `t in [0, 1]` (`use_target > 0.0`).
    LerpTo { target: [f32; 3], t: f32 },
}

/// Command emitted by `CEffAction::RunTask` (`0x4c0c10..0x4c1229`) for a combat actor slot.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionCommand {
    /// First tick of an action track: start one-shot `z%02d` clip (if `action_id > 0`).
    Start { slot: usize, clip: Option<String> },
    /// Per-tick native position, motion-facing, and alpha delta update.
    Update {
        slot: usize,
        position: ActionPositionStep,
        always_face_motion: bool,
        alpha_delta: Option<f32>,
    },
    /// Track completion: optionally snap actor yaw to `final_facing` degrees (`words[23] > 0.0`).
    Finish {
        slot: usize,
        final_facing: Option<f32>,
    },
}

#[derive(Debug, Clone, Copy)]
struct ActionEffectTrack {
    action_id: i32,
    velocity: [f32; 3],
    target: [f32; 3],
    alpha_speed: f32,
    use_target: bool,
    delay: f32,
    duration: f32,
    role_slot: i32,
    always_face_motion: bool,
    final_facing: f32,
}

impl ActionEffectTrack {
    fn from_track(track: &EffectTrack) -> Result<Self, PlaybackError> {
        let action_id_f = f32::from_bits(track.words[0]);
        let velocity = [
            f32::from_bits(track.words[1]),
            f32::from_bits(track.words[2]),
            f32::from_bits(track.words[3]),
        ];
        let target = [
            f32::from_bits(track.words[10]),
            f32::from_bits(track.words[11]),
            f32::from_bits(track.words[12]),
        ];
        let alpha_speed = f32::from_bits(track.words[14]);
        let use_target_f = f32::from_bits(track.words[17]);
        let delay = f32::from_bits(track.words[18]);
        let duration = f32::from_bits(track.words[19]);
        let role_slot_f = f32::from_bits(track.words[21]);
        let flags_word = track.words[22];
        let final_facing = f32::from_bits(track.words[23]);

        let all_finite = [
            action_id_f,
            velocity[0],
            velocity[1],
            velocity[2],
            target[0],
            target[1],
            target[2],
            alpha_speed,
            use_target_f,
            delay,
            duration,
            role_slot_f,
            final_facing,
        ]
        .into_iter()
        .all(f32::is_finite);
        if !all_finite {
            return Err(PlaybackError::InvalidParameters);
        }

        Ok(Self {
            action_id: action_id_f.round() as i32,
            velocity,
            target,
            alpha_speed,
            use_target: use_target_f > 0.0,
            delay,
            duration,
            role_slot: role_slot_f.round() as i32,
            always_face_motion: ((flags_word >> 8) & 0xff) != 0,
            final_facing,
        })
    }

    fn valid_slot(&self) -> Option<usize> {
        (0..ACTOR_SLOT_LIMIT)
            .contains(&self.role_slot)
            .then_some(self.role_slot as usize)
    }

    fn clip_name(&self) -> Option<String> {
        (self.action_id > 0).then(|| format!("z{:02}", self.action_id))
    }

    fn final_facing_option(&self) -> Option<f32> {
        (self.final_facing > 0.0).then_some(self.final_facing)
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
    spec: ActionEffectTrack,
    scheduled_at: f32,
    phase: TrackPhase,
}

/// Live `CEffAction` instance state.
#[derive(Debug, Clone)]
pub struct ActionPlayback {
    tracks: Vec<ActiveTrack>,
    clock: f32,
}

impl ActionPlayback {
    pub fn new(template: &EffectTemplate, now: f32) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Action {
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
        if self.tracks.len() >= MAX_ACTION_TRACKS {
            return Err(PlaybackError::InvalidParameters);
        }
        self.tracks.push(ActiveTrack {
            spec: ActionEffectTrack::from_track(track)?,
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

    pub fn force_end(&mut self) -> Vec<ActionCommand> {
        let mut commands = Vec::new();
        for track in &mut self.tracks {
            if matches!(track.phase, TrackPhase::Running { .. })
                && let Some(slot) = track.spec.valid_slot()
            {
                commands.push(ActionCommand::Finish {
                    slot,
                    final_facing: track.spec.final_facing_option(),
                });
            }
            track.phase = TrackPhase::Finished;
        }
        commands
    }

    pub fn advance_to(&mut self, now: f32) -> Result<Vec<ActionCommand>, PlaybackError> {
        if !now.is_finite() {
            return Err(PlaybackError::InvalidParameters);
        }
        if now < self.clock {
            return Err(PlaybackError::InvalidClock);
        }
        let delta = now - self.clock;
        self.clock = now;
        let mut commands = Vec::new();
        for track in &mut self.tracks {
            match track.phase {
                TrackPhase::Finished => continue,
                TrackPhase::Waiting => {
                    if now - track.scheduled_at >= track.spec.delay {
                        track.phase = TrackPhase::Running {
                            started_at: now,
                            triggered: false,
                        };
                    } else {
                        continue;
                    }
                }
                TrackPhase::Running { .. } => {}
            }
            if let TrackPhase::Running {
                started_at,
                ref mut triggered,
            } = track.phase
            {
                let elapsed = now - started_at;
                // Native 0x4c0cb9..0x4c0cdb clamps final-tick delta when elapsed > duration.
                let dt = if elapsed > track.spec.duration {
                    (delta - (elapsed - track.spec.duration)).max(0.0)
                } else {
                    delta
                };
                if let Some(slot) = track.spec.valid_slot() {
                    if !*triggered {
                        commands.push(ActionCommand::Start {
                            slot,
                            clip: track.spec.clip_name(),
                        });
                    }
                    let position = if !track.spec.use_target {
                        ActionPositionStep::Integrate([
                            track.spec.velocity[0] * dt,
                            track.spec.velocity[1] * dt,
                            track.spec.velocity[2] * dt,
                        ])
                    } else if track.spec.duration - elapsed <= 0.0 || track.spec.duration <= 0.0 {
                        ActionPositionStep::LerpTo {
                            target: track.spec.target,
                            t: 1.0,
                        }
                    } else {
                        ActionPositionStep::LerpTo {
                            target: track.spec.target,
                            t: (elapsed / track.spec.duration).clamp(0.0, 1.0),
                        }
                    };
                    let alpha_delta =
                        (track.spec.alpha_speed != 0.0).then_some(track.spec.alpha_speed * dt);
                    commands.push(ActionCommand::Update {
                        slot,
                        position,
                        always_face_motion: track.spec.always_face_motion,
                        alpha_delta,
                    });
                }
                *triggered = true;
                if elapsed >= track.spec.duration {
                    if let Some(slot) = track.spec.valid_slot() {
                        commands.push(ActionCommand::Finish {
                            slot,
                            final_facing: track.spec.final_facing_option(),
                        });
                    }
                    track.phase = TrackPhase::Finished;
                }
            }
        }
        Ok(commands)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action_template() -> EffectTemplate {
        EffectTemplate {
            id: 0,
            kind: EffectKind::Action,
            name: "action".into(),
            audio_prefix: None,
            resource_name: None,
            properties: [0; 28],
        }
    }

    #[test]
    fn action_playback_integrates_velocity_alpha_and_final_facing() {
        let mut words = [0u32; 31];
        words[0] = 3.0f32.to_bits(); // z03
        words[1] = 10.0f32.to_bits(); // vx
        words[2] = 0.0f32.to_bits(); // vy
        words[3] = (-20.0f32).to_bits(); // vz
        words[14] = (-0.5f32).to_bits(); // alpha_speed
        words[18] = 0.25f32.to_bits(); // delay
        words[19] = 0.5f32.to_bits(); // duration
        words[21] = 2.0f32.to_bits(); // role_slot = 2
        words[22] = 1u32 << 8; // always_face_motion = true
        words[23] = 135.0f32.to_bits(); // final_facing = 135 deg
        let track = EffectTrack { words };

        let mut playback = ActionPlayback::new(&action_template(), 1.0).unwrap();
        playback.schedule(&track).unwrap();

        assert!(playback.advance_to(1.125).unwrap().is_empty());
        assert!(!playback.finished());

        // Start tick at t = 1.25 (elapsed = 0.0, dt = 0.125)
        let cmds = playback.advance_to(1.25).unwrap();
        assert_eq!(
            cmds[0],
            ActionCommand::Start {
                slot: 2,
                clip: Some("z03".into())
            }
        );
        assert_eq!(
            cmds[1],
            ActionCommand::Update {
                slot: 2,
                position: ActionPositionStep::Integrate([1.25, 0.0, -2.5]),
                always_face_motion: true,
                alpha_delta: Some(-0.0625),
            }
        );
        assert!(!playback.finished());

        // Overshoot past duration (1.25 + 0.5 = 1.75 -> advance to 2.0, delta = 0.75, clamped dt = 0.5)
        let end_cmds = playback.advance_to(2.0).unwrap();
        assert_eq!(
            end_cmds[0],
            ActionCommand::Update {
                slot: 2,
                position: ActionPositionStep::Integrate([5.0, 0.0, -10.0]),
                always_face_motion: true,
                alpha_delta: Some(-0.25),
            }
        );
        assert_eq!(
            end_cmds[1],
            ActionCommand::Finish {
                slot: 2,
                final_facing: Some(135.0),
            }
        );
        assert!(playback.finished());
    }

    #[test]
    fn action_playback_lerps_to_target_and_handles_force_end() {
        let mut words = [0u32; 31];
        words[0] = 12.0f32.to_bits(); // z12
        words[10] = 100.0f32.to_bits();
        words[11] = 20.0f32.to_bits();
        words[12] = (-50.0f32).to_bits();
        words[17] = 1.0f32.to_bits(); // use_target = true
        words[18] = 0.0f32.to_bits();
        words[19] = 1.0f32.to_bits();
        words[21] = 0.0f32.to_bits(); // role_slot = 0
        words[23] = 90.0f32.to_bits();
        let track = EffectTrack { words };

        let mut playback = ActionPlayback::new(&action_template(), 0.0).unwrap();
        playback.schedule(&track).unwrap();

        let cmds = playback.advance_to(0.0).unwrap();
        assert_eq!(
            cmds[0],
            ActionCommand::Start {
                slot: 0,
                clip: Some("z12".into())
            }
        );
        assert_eq!(
            cmds[1],
            ActionCommand::Update {
                slot: 0,
                position: ActionPositionStep::LerpTo {
                    target: [100.0, 20.0, -50.0],
                    t: 0.0
                },
                always_face_motion: false,
                alpha_delta: None,
            }
        );

        let mid = playback.advance_to(0.5).unwrap();
        assert_eq!(
            mid[0],
            ActionCommand::Update {
                slot: 0,
                position: ActionPositionStep::LerpTo {
                    target: [100.0, 20.0, -50.0],
                    t: 0.5
                },
                always_face_motion: false,
                alpha_delta: None,
            }
        );

        let forced = playback.force_end();
        assert_eq!(
            forced,
            vec![ActionCommand::Finish {
                slot: 0,
                final_facing: Some(90.0)
            }]
        );
        assert!(playback.finished());
    }
}
