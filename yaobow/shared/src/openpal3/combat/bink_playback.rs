//! Clean-room PAL3/PAL3A `CEffBink` (`EffectKind::Bink`, `0x62696e6b`) playback.
//!
//! Recovered from `PAL3unpacked.exe`:
//! - `CEffBink::Init` (`0x4c2180..0x4c2235`): copies the 128-byte template path prefix at
//!   `param + 0x28` (`EffectTemplate::resource_name`) into `this + 0x30`.
//! - `CEffBink::CreateTask` (`0x4c2280..0x4c24ac`): stores the 31-dword `EffParam` copy and
//!   schedules `RunTask` (`0x4c24b0`) with `delay = words[18]` (`+0x48`) and
//!   `duration = words[19]` (`+0x4c`).
//! - `CEffBink::RunTask` (`0x4c24b0..0x4c25b5`):
//!   - `words[0]` (`+0x18`): `bink_id` (float; when `!= 0.0`, truncated via `fistp` and formatted
//!     with `"%s%03d.bik"` at `0x5d4ebc`).
//!   - `words[1]` (`+0x1c`): `play_time` (seconds after task start when the Bink video triggers).
//!   - Once triggered (`current_time - start_time >= play_time`), emits a one-shot `BinkCue` and
//!     immediately marks the task finished (`[edi + 8] = 4`, `0x4c2589`).
//!   - Otherwise finishes when `force_end` is set or `current_time - start_time >= duration`.

use fileformats::pal3::effect::{EffectKind, EffectTemplate, EffectTrack};

use super::effect_playback::PlaybackError;
use super::native_integer;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinkCue {
    /// Native formatted path `"%s%03d.bik"` (`0x5d4ebc`).
    pub path: String,
    /// File stem suitable for `AssetManager::try_load_movie_data`.
    pub movie_name: String,
}

#[derive(Debug, Clone)]
struct ScheduledBink {
    created_at: f32,
    delay: f32,
    duration: f32,
    bink_id: i32,
    bink_id_nonzero: bool,
    play_time: f32,
    started: bool,
    start_time: f32,
    force_end: bool,
    finished: bool,
}

#[derive(Debug, Clone)]
pub struct BinkPlayback {
    prefix: String,
    last_time: f32,
    tasks: Vec<ScheduledBink>,
}

impl BinkPlayback {
    pub fn new(template: &EffectTemplate, current_time: f32) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Bink {
            return Err(PlaybackError::UnsupportedKind);
        }
        if !current_time.is_finite() || current_time < 0.0 {
            return Err(PlaybackError::InvalidClock);
        }
        Ok(Self {
            prefix: template.resource_name.clone().unwrap_or_default(),
            last_time: current_time,
            tasks: Vec::new(),
        })
    }

    pub fn schedule(&mut self, track: &EffectTrack) -> Result<(), PlaybackError> {
        let raw_id = f32::from_bits(track.words[0]);
        let play_time = f32::from_bits(track.words[1]);
        let delay = f32::from_bits(track.words[18]);
        let duration = f32::from_bits(track.words[19]);
        if !raw_id.is_finite()
            || !play_time.is_finite()
            || !delay.is_finite()
            || !duration.is_finite()
            || delay < 0.0
            || duration < 0.0
        {
            return Err(PlaybackError::InvalidParameters);
        }
        let bink_id = native_integer(raw_id);
        self.tasks.push(ScheduledBink {
            created_at: self.last_time,
            delay,
            duration,
            bink_id,
            bink_id_nonzero: raw_id != 0.0,
            play_time,
            started: false,
            start_time: 0.0,
            force_end: false,
            finished: false,
        });
        Ok(())
    }

    pub fn advance_to(&mut self, current_time: f32) -> Result<Vec<BinkCue>, PlaybackError> {
        if !current_time.is_finite() || current_time < 0.0 || current_time < self.last_time {
            return Err(PlaybackError::InvalidClock);
        }
        self.last_time = current_time;

        let mut cues = Vec::new();
        for task in &mut self.tasks {
            if task.finished {
                continue;
            }
            if !task.started {
                if current_time < task.created_at + task.delay {
                    continue;
                }
                task.started = true;
                task.start_time = current_time;
            }

            let elapsed = current_time - task.start_time;
            if task.bink_id_nonzero && elapsed >= task.play_time {
                let path = format!("{}{:03}.bik", self.prefix, task.bink_id);
                let movie_name = movie_name_from_bink_path(&path);
                cues.push(BinkCue { path, movie_name });
                task.finished = true;
                continue;
            }

            if task.force_end || elapsed >= task.duration {
                task.finished = true;
            }
        }
        Ok(cues)
    }

    pub fn force_end(&mut self) {
        for task in &mut self.tasks {
            task.force_end = true;
        }
    }

    pub fn reset(&mut self, current_time: f32) -> Result<(), PlaybackError> {
        if !current_time.is_finite() || current_time < 0.0 {
            return Err(PlaybackError::InvalidClock);
        }
        self.last_time = current_time;
        self.tasks.clear();
        Ok(())
    }

    pub fn finished(&self) -> bool {
        self.tasks.iter().all(|task| task.finished)
    }
}

fn movie_name_from_bink_path(path: &str) -> String {
    let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    file_name
        .strip_suffix(".bik")
        .or_else(|| file_name.strip_suffix(".BIK"))
        .unwrap_or(file_name)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bink_template(prefix: &str) -> EffectTemplate {
        EffectTemplate {
            id: 1,
            kind: EffectKind::Bink,
            name: "bink".into(),
            audio_prefix: None,
            resource_name: Some(prefix.into()),
            properties: [0; 28],
        }
    }

    #[test]
    fn bink_playback_emits_cue_after_delay_and_play_time_then_finishes() {
        let mut words = [0u32; 31];
        words[0] = 7.0f32.to_bits(); // bink_id = 7 -> 007.bik
        words[1] = 0.25f32.to_bits(); // play_time
        words[18] = 0.5f32.to_bits(); // delay
        words[19] = 2.0f32.to_bits(); // duration
        let track = EffectTrack { words };

        let mut playback = BinkPlayback::new(&bink_template("movie\\effect\\"), 1.0).unwrap();
        playback.schedule(&track).unwrap();

        assert!(playback.advance_to(1.25).unwrap().is_empty());
        assert!(!playback.finished());

        // Starts at t = 1.5 (elapsed = 0.0 < play_time 0.25)
        assert!(playback.advance_to(1.5).unwrap().is_empty());
        assert!(!playback.finished());

        // Triggers at t = 1.75 (elapsed = 0.25 >= play_time)
        let cues = playback.advance_to(1.75).unwrap();
        assert_eq!(
            cues,
            vec![BinkCue {
                path: "movie\\effect\\007.bik".into(),
                movie_name: "007".into(),
            }]
        );
        assert!(playback.finished());
    }

    #[test]
    fn bink_playback_skips_zero_id_and_finishes_on_duration_or_force_end() {
        let mut words = [0u32; 31];
        words[0] = 0.0f32.to_bits();
        words[1] = 0.0f32.to_bits();
        words[18] = 0.0f32.to_bits();
        words[19] = 1.0f32.to_bits();
        let track = EffectTrack { words };

        let mut playback = BinkPlayback::new(&bink_template("movie\\"), 0.0).unwrap();
        playback.schedule(&track).unwrap();
        assert!(playback.advance_to(0.5).unwrap().is_empty());
        assert!(!playback.finished());
        playback.force_end();
        assert!(playback.advance_to(0.5).unwrap().is_empty());
        assert!(playback.finished());
    }
}
