use anyhow::{Context, Result, bail};
use radiance::audio::AudioSource;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndingMusicKind {
    FadeOut,
    Restore,
}

/// Runtime music factor, separate from persisted user/channel volume.
/// The ordinary ending group shares its captured value between callbacks.
pub struct EndingMusicState {
    gain: f32,
    saved: Option<f32>,
}

impl Default for EndingMusicState {
    fn default() -> Self {
        Self {
            gain: 1.,
            saved: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MusicCommand {
    Gain(f32),
    StopStream(usize),
}

#[derive(Default)]
pub struct EndingMusicStep {
    commands: Vec<MusicCommand>,
    pub finished: bool,
}

impl EndingMusicStep {
    pub fn commands(&self) -> &[MusicCommand] {
        &self.commands
    }

    /// Empty stream slots are native null handles: gain/stop are no-ops.
    pub fn apply(&self, streams: &mut [Option<&mut dyn AudioSource>; 3]) {
        for command in &self.commands {
            match *command {
                MusicCommand::Gain(gain) => {
                    for stream in streams.iter_mut().flatten() {
                        stream.set_gain(gain);
                    }
                }
                MusicCommand::StopStream(index) => {
                    if let Some(stream) = &mut streams[index] {
                        stream.stop();
                    }
                }
            }
        }
    }
}

/// Native 0x502300 and 0x5021c0. Unlike the UI callbacks, initialization
/// can write volume and finish immediately; keyboard input does not skip it.
pub struct EndingMusicTask {
    kind: EndingMusicKind,
    start: f32,
    duration: f32,
    initial_gain: f32,
    initialized: bool,
    finished: bool,
    last_time: Option<f32>,
}

impl EndingMusicTask {
    pub fn new(kind: EndingMusicKind, start: f32, duration: f32) -> Result<Self> {
        if !start.is_finite() || !duration.is_finite() || duration <= 0. {
            bail!("Invalid ending music clock");
        }
        Ok(Self {
            kind,
            start,
            duration,
            initial_gain: 0.,
            initialized: false,
            finished: false,
            last_time: None,
        })
    }

    /// manage_music is the native5833bc mask0x04 policy, not "volume > 0".
    /// The caller must own both the group and the runtime music state.
    pub fn advance_to(
        &mut self,
        now: f32,
        manage_music: bool,
        cancelled: bool,
        group_valid: bool,
        music: &mut EndingMusicState,
    ) -> Result<EndingMusicStep> {
        if !group_valid
            || !now.is_finite()
            || now < self.start
            || self.last_time.is_some_and(|last| now < last)
        {
            bail!("Invalidated ending music task or clock");
        }
        let mut step = EndingMusicStep::default();
        if self.finished {
            self.last_time = Some(now);
            step.finished = true;
            return Ok(step);
        }
        if !self.initialized {
            if !manage_music {
                self.initialized = true;
                self.finished = true;
                self.last_time = Some(now);
                step.finished = true;
                return Ok(step);
            }
            match self.kind {
                EndingMusicKind::FadeOut => music.saved = Some(music.gain),
                EndingMusicKind::Restore => {
                    let saved = music.saved.context("Missing captured ending music gain")?;
                    self.initial_gain = music.gain;
                    if self.initial_gain >= saved {
                        self.initialized = true;
                        self.finished = true;
                        self.last_time = Some(now);
                        step.finished = true;
                        return Ok(step);
                    }
                }
            }
            self.initialized = true;
        }
        self.last_time = Some(now);
        let saved = music.saved.context("Missing captured ending music gain")?;
        let elapsed = f64::from(now) - f64::from(self.start);
        let remaining = 1. - elapsed / f64::from(self.duration);
        let gain = match self.kind {
            EndingMusicKind::FadeOut => remaining * f64::from(saved),
            // This really starts at saved, moves toward initial, then forces
            // saved at completion. Do not replace it with a conventional fade-in.
            EndingMusicKind::Restore => {
                remaining * (f64::from(saved) - f64::from(self.initial_gain))
                    + f64::from(self.initial_gain)
            }
        };
        music.gain = (gain as f32).min(saved).max(0.);
        step.commands.push(MusicCommand::Gain(music.gain));
        self.finished = cancelled || elapsed > f64::from(self.duration);
        if self.finished {
            match self.kind {
                EndingMusicKind::FadeOut => {
                    for index in [1, 0, 2] {
                        step.commands.push(MusicCommand::StopStream(index));
                    }
                }
                EndingMusicKind::Restore => {
                    music.gain = saved;
                    step.commands.push(MusicCommand::Gain(saved));
                }
            }
        }
        step.finished = self.finished;
        Ok(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::audio::{AudioMemorySource, AudioSourceState, Codec};
    use std::sync::{Arc, Mutex};

    #[test]
    fn ending_music_skips_disabled_policy_and_cancels_on_the_initial_callback() {
        let mut music = EndingMusicState::default();
        let mut task = EndingMusicTask::new(EndingMusicKind::FadeOut, 17., 0.5).unwrap();
        assert!(
            task.advance_to(17., true, false, false, &mut music)
                .is_err()
        );
        assert!(music.saved.is_none());
        let skipped = task
            .advance_to(17., false, false, true, &mut music)
            .unwrap();
        assert!(skipped.finished && skipped.commands().is_empty());
        assert_eq!(music.gain, 1.);
        assert!(music.saved.is_none());
        let mut restore = EndingMusicTask::new(EndingMusicKind::Restore, 17., 0.2).unwrap();
        assert!(
            restore
                .advance_to(17., true, false, true, &mut music)
                .is_err()
        );
        assert_eq!(music.gain, 1.);
        let mut task = EndingMusicTask::new(EndingMusicKind::FadeOut, 17., 0.5).unwrap();
        let cancelled = task.advance_to(17., true, true, true, &mut music).unwrap();
        assert_eq!(
            cancelled.commands(),
            &[
                MusicCommand::Gain(1.),
                MusicCommand::StopStream(1),
                MusicCommand::StopStream(0),
                MusicCommand::StopStream(2),
            ]
        );
        assert!(cancelled.finished);
        assert!(
            task.advance_to(18., true, false, true, &mut music)
                .unwrap()
                .commands()
                .is_empty()
        );
    }

    #[test]
    fn ending_music_preserves_native_restore_curve_and_strict_duration_boundary() {
        let mut music = EndingMusicState {
            gain: 0.,
            saved: Some(0.75),
        };
        let mut task = EndingMusicTask::new(EndingMusicKind::Restore, 17., 0.5).unwrap();
        assert_eq!(
            task.advance_to(17., true, false, true, &mut music)
                .unwrap()
                .commands(),
            &[MusicCommand::Gain(0.75)]
        );
        assert!(task.advance_to(16., true, false, true, &mut music).is_err());
        assert_eq!(
            task.advance_to(17.25, true, false, true, &mut music)
                .unwrap()
                .commands(),
            &[MusicCommand::Gain(0.375)]
        );
        let at_end = task
            .advance_to(17.5, true, false, true, &mut music)
            .unwrap();
        assert!(!at_end.finished);
        assert_eq!(at_end.commands(), &[MusicCommand::Gain(0.)]);
        let after = task.advance_to(18., true, false, true, &mut music).unwrap();
        assert!(after.finished);
        assert_eq!(
            after.commands(),
            &[MusicCommand::Gain(0.), MusicCommand::Gain(0.75)]
        );
    }

    #[test]
    #[ignore = "requires PAL3_ENDING_MUSIC_ORACLE from the original executable and DLL"]
    fn ending_music_matches_original_gain_capture_restore_and_stream_stop_order() {
        let data: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_ENDING_MUSIC_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        let mut frames = 0;
        for case in data["cases"].as_array().unwrap() {
            let kind = if case["mode"] == "out" {
                EndingMusicKind::FadeOut
            } else {
                EndingMusicKind::Restore
            };
            let mut music = EndingMusicState {
                gain: case["gain"].as_f64().unwrap() as f32,
                saved: Some(case["saved"].as_f64().unwrap() as f32),
            };
            let mut task = EndingMusicTask::new(
                kind,
                case["start"].as_f64().unwrap() as f32,
                case["duration"].as_f64().unwrap() as f32,
            )
            .unwrap();
            for frame in case["frames"].as_array().unwrap() {
                let report = task
                    .advance_to(
                        frame["time"].as_f64().unwrap() as f32,
                        case["enabled"].as_bool().unwrap(),
                        frame["cancelled"].as_bool().unwrap(),
                        true,
                        &mut music,
                    )
                    .unwrap();
                assert_eq!(report.finished, frame["done"].as_bool().unwrap());
                assert!((music.gain - frame["gain"].as_f64().unwrap() as f32).abs() < 0.000001);
                assert_eq!(music.saved, Some(frame["saved"].as_f64().unwrap() as f32));
                let commands = frame["commands"].as_array().unwrap();
                assert_eq!(report.commands().len(), commands.len());
                for (command, native) in report.commands().iter().zip(commands) {
                    match *command {
                        MusicCommand::Gain(value) => {
                            assert_eq!(native[0], "gain");
                            assert!((value - native[1].as_f64().unwrap() as f32).abs() < 0.000001);
                        }
                        MusicCommand::StopStream(index) => {
                            assert_eq!(native[0], "stop");
                            assert_eq!(index, native[1].as_u64().unwrap() as usize);
                        }
                    }
                }
                frames += 1;
            }
        }
        assert!(frames > 0);
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Event {
        Gain(usize, f32),
        Stop(usize),
    }

    struct Source {
        index: usize,
        events: Arc<Mutex<Vec<Event>>>,
        playing: bool,
    }

    impl AudioSource for Source {
        fn update(&mut self) {}
        fn play(&mut self, _: bool) {
            self.playing = true;
        }
        fn restart(&mut self) {
            self.playing = true;
        }
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn stop(&mut self) {
            self.playing = false;
            self.events.lock().unwrap().push(Event::Stop(self.index));
        }
        fn state(&self) -> AudioSourceState {
            if self.playing {
                AudioSourceState::Playing
            } else {
                AudioSourceState::Stopped
            }
        }
        fn set_gain(&mut self, gain: f32) {
            self.events
                .lock()
                .unwrap()
                .push(Event::Gain(self.index, gain));
        }
    }

    impl AudioMemorySource for Source {
        fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
    }

    #[test]
    fn ending_music_applies_to_music_streams_without_changing_user_volume_or_effects() {
        use crate::audio_mix::{AudioChannel, AudioMix, mixed_source};
        let mix = Arc::new(AudioMix::new(0.5, 0.8));
        let events = Arc::new(Mutex::new(Vec::new()));
        let source = |index, channel| {
            mixed_source(
                Box::new(Source {
                    index,
                    events: events.clone(),
                    playing: true,
                }),
                mix.clone(),
                channel,
            )
        };
        let mut streams = [
            source(0, AudioChannel::Music),
            source(1, AudioChannel::Music),
            source(2, AudioChannel::Music),
        ];
        let mut sound = source(3, AudioChannel::Sound);
        let mut task = EndingMusicTask::new(EndingMusicKind::FadeOut, 17., 0.5).unwrap();
        let mut music = EndingMusicState::default();
        for now in [17., 17.25, 17.5, 18.] {
            let step = task.advance_to(now, true, false, true, &mut music).unwrap();
            let [a, b, c] = &mut streams;
            step.apply(&mut [Some(a.as_mut()), Some(b.as_mut()), Some(c.as_mut())]);
        }
        sound.update();
        assert_eq!(mix.music(), 0.5);
        assert_eq!(mix.sound(), 0.8);
        assert_eq!(sound.state(), AudioSourceState::Playing);
        let log = events.lock().unwrap();
        for index in 0..3 {
            assert!(log.contains(&Event::Gain(index, 0.25)));
            assert!(log.contains(&Event::Gain(index, 0.)));
            assert_eq!(streams[index].state(), AudioSourceState::Stopped);
        }
        let stops: Vec<_> = log
            .iter()
            .filter(|e| matches!(e, Event::Stop(_)))
            .copied()
            .collect();
        assert_eq!(stops, [Event::Stop(1), Event::Stop(0), Event::Stop(2)]);
        assert_eq!(
            log.iter()
                .filter(|e| matches!(e, Event::Gain(3, _)))
                .count(),
            1
        );
    }
}
