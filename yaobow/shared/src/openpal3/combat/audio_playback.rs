use std::{cell::RefCell, collections::HashMap, io, rc::Rc};

use fileformats::pal3::effect::{
    EffectCatalog, EffectKind, EffectObject, EffectTemplate, EffectTrack,
};
use radiance::audio::{AudioMemorySource, Codec};

use crate::openpal3::states::global_state::GlobalState;

use super::{
    battle::BattleState,
    effect_playback::{CallbackPlayback, PlaybackError},
    native_integer,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCue {
    pub name: String,
}

impl AudioCue {
    /// Native audio cues are non-positional, single plays. Their sources live
    /// in the world sound pool until completion, not until the effect track ends.
    pub fn play(&self, state: &mut GlobalState) -> io::Result<()> {
        state.play_combat_sound(&self.name)
    }
}

/// Native 0x4f8af0 -> clear condition23 with notification, even if already clear.
pub(super) fn victory_cleanup_cues(battle: &BattleState) -> Vec<AudioCue> {
    (0..5)
        .filter(|&slot| battle.actor(slot).is_some())
        .map(|_| AudioCue {
            name: "wd020".into(),
        })
        .collect()
}

#[derive(Default)]
pub struct CombatAudioBank {
    sources: HashMap<String, CachedVoice>,
}

struct CachedVoice {
    source: Rc<RefCell<Box<dyn AudioMemorySource>>>,
    looping: bool,
}

impl CombatAudioBank {
    /// Native 0x53dfb0 caches by cue name; gbSound2DNode::Play reuses its sample
    /// handle. Repeating a cue restarts it instead of adding an overlapping voice.
    pub fn play(
        &mut self,
        name: &str,
        load: impl FnOnce(&str) -> io::Result<Vec<u8>>,
        create: impl FnOnce() -> Box<dyn AudioMemorySource>,
    ) -> io::Result<Rc<RefCell<Box<dyn AudioMemorySource>>>> {
        self.play_with_looping(name, false, load, create)
    }

    pub fn play_with_looping(
        &mut self,
        name: &str,
        looping: bool,
        load: impl FnOnce(&str) -> io::Result<Vec<u8>>,
        create: impl FnOnce() -> Box<dyn AudioMemorySource>,
    ) -> io::Result<Rc<RefCell<Box<dyn AudioMemorySource>>>> {
        if let Some(voice) = self.sources.get_mut(name) {
            if voice.looping == looping {
                voice.source.borrow_mut().restart();
            } else {
                voice.source.borrow_mut().restart_with_looping(looping);
                voice.looping = looping;
            }
            return Ok(voice.source.clone());
        }
        let data = load(name)?;
        let mut source = create();
        source.set_data(data, Codec::Wav);
        source.set_relative(true);
        source.play(looping);
        let source = Rc::new(RefCell::new(source));
        self.sources.insert(
            name.to_owned(),
            CachedVoice {
                source: source.clone(),
                looping,
            },
        );
        Ok(source)
    }

    pub fn stop(&mut self, name: &str) {
        if let Some(voice) = self.sources.get(name) {
            voice.source.borrow_mut().stop();
        }
    }
}

pub struct AudioPlayback {
    prefix: String,
    scheduler: CallbackPlayback,
}

impl AudioPlayback {
    pub fn new(prefix: String, now: f32) -> Result<Self, PlaybackError> {
        if prefix.contains('\0') {
            return Err(PlaybackError::InvalidParameters);
        }
        Ok(Self {
            prefix,
            scheduler: CallbackPlayback::new([0.0; 3], 0, now)?,
        })
    }

    pub fn from_object(
        catalog: &EffectCatalog,
        object: &EffectObject,
        now: f32,
    ) -> Result<Self, PlaybackError> {
        let template = catalog
            .template(object.template_id)
            .ok_or(PlaybackError::UnknownTemplate)?;
        Self::from_template(template, object, now)
    }

    pub(super) fn from_template(
        template: &EffectTemplate,
        object: &EffectObject,
        now: f32,
    ) -> Result<Self, PlaybackError> {
        if template.kind != EffectKind::Audio {
            return Err(PlaybackError::UnsupportedKind);
        }
        let prefix = template
            .audio_prefix
            .as_ref()
            .ok_or(PlaybackError::InvalidParameters)?;
        let mut playback = Self::new(prefix.clone(), now)?;
        for track in &object.tracks {
            playback.queue(track)?;
        }
        Ok(playback)
    }

    pub fn queue(&mut self, track: &EffectTrack) -> Result<usize, PlaybackError> {
        self.scheduler.queue(track)
    }

    pub fn abort(&mut self) {
        self.scheduler.abort();
    }

    pub fn finished(&self) -> bool {
        self.scheduler.finished()
    }

    /// Native 0x4c1b00 applies per-channel offsets relative to actual track
    /// activation. Missed/failed playback calls are consumed rather than retried.
    pub fn advance_to(&mut self, now: f32) -> Result<Vec<AudioCue>, PlaybackError> {
        let prefix = &self.prefix;
        let mut cues = Vec::new();
        self.scheduler.advance_with(now, |track, now| {
            for (channel, (id, delay)) in
                [(0, 1), (2, 3), (8, 10), (11, 12)].into_iter().enumerate()
            {
                let value = f32::from_bits(track.track.words[id]);
                let delay = f32::from_bits(track.track.words[delay]);
                if !track.consumed[channel]
                    && value != 0.0
                    && f64::from(now) - f64::from(track.starts[2]) >= f64::from(delay)
                {
                    track.consumed[channel] = true;
                    cues.push(AudioCue {
                        name: format!("{prefix}{:03}", native_integer(value)),
                    });
                }
            }
        })?;
        Ok(cues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::audio::{AudioSource, AudioSourceState};
    use std::sync::{Arc, Mutex};

    struct RecordedSource(Arc<Mutex<Vec<&'static str>>>);

    impl AudioSource for RecordedSource {
        fn update(&mut self) {}
        fn play(&mut self, looping: bool) {
            assert!(!looping);
            self.0.lock().unwrap().push("play");
        }
        fn restart(&mut self) {
            self.0.lock().unwrap().push("restart");
        }
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn stop(&mut self) {
            self.0.lock().unwrap().push("stop");
        }
        fn state(&self) -> AudioSourceState {
            AudioSourceState::Playing
        }
        fn set_relative(&mut self, relative: bool) {
            assert!(relative);
            self.0.lock().unwrap().push("relative");
        }
    }

    impl AudioMemorySource for RecordedSource {
        fn set_data(&mut self, _data: Vec<u8>, codec: Codec) {
            assert!(codec == Codec::Wav);
            self.0.lock().unwrap().push("data");
        }
    }

    #[test]
    #[ignore = "requires PAL3_VICTORY_CLEANUP_AUDIO_ORACLE; original condition setter and sound requests"]
    fn victory_cleanup_cues_match_original_presence_and_condition_boundaries() {
        use crate::openpal3::{
            combat::{battle::PhysicalActor, timeline::Opening},
            states::stats::{Attributes, Resources},
        };
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_VICTORY_CLEANUP_AUDIO_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let present = case["present"].as_u64().unwrap();
            let actors = std::array::from_fn(|slot| {
                if slot < 5 && present & (1 << slot) == 0 || slot > 5 {
                    return None;
                }
                let mut actor = PhysicalActor::new(
                    20,
                    Attributes {
                        hp: 100,
                        ..Default::default()
                    },
                    Resources {
                        hp: 100,
                        ..Default::default()
                    },
                );
                actor.vitals.enabled = case["enabled"].as_u64().unwrap() & (1 << slot) != 0;
                actor.vitals.removed = case["removed"].as_u64().unwrap() & (1 << slot) != 0;
                actor.vitals.invulnerable =
                    case["invulnerable"].as_u64().unwrap() & (1 << slot) != 0;
                actor.unsupported_turn_effects = case["other_conditions"] != 0;
                Some(actor)
            });
            let battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
            let expected: Vec<_> = case["audio"]
                .as_array()
                .unwrap()
                .iter()
                .map(|cue| {
                    assert_eq!(cue["condition"], 23);
                    assert_eq!(cue["count"], 1);
                    AudioCue {
                        name: cue["name"].as_str().unwrap().into(),
                    }
                })
                .collect();
            assert_eq!(victory_cleanup_cues(&battle), expected, "{case}");
        }
    }

    #[test]
    fn repeated_combat_cue_restarts_cached_voice_without_reloading_or_overlapping() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut bank = CombatAudioBank::default();
        let first = bank
            .play(
                "wd168",
                |_| Ok(vec![]),
                || Box::new(RecordedSource(calls.clone())),
            )
            .unwrap();
        let second = bank
            .play(
                "wd168",
                |_| panic!("cached sound must not reload"),
                || panic!("cached sound must not allocate another voice"),
            )
            .unwrap();
        assert!(Rc::ptr_eq(&first, &second));
        assert_eq!(
            *calls.lock().unwrap(),
            ["data", "relative", "play", "restart"]
        );
        let other = bank
            .play(
                "wd177",
                |_| Ok(vec![]),
                || Box::new(RecordedSource(calls.clone())),
            )
            .unwrap();
        assert!(!Rc::ptr_eq(&first, &other));
    }

    #[test]
    fn missing_sound_does_not_allocate_or_cache_a_voice() {
        let mut bank = CombatAudioBank::default();
        let result = bank.play(
            "wd168",
            |_| Err(io::Error::from(io::ErrorKind::NotFound)),
            || panic!("failed sound load must not allocate"),
        );
        assert!(result.is_err());
        let calls = Arc::new(Mutex::new(Vec::new()));
        bank.play(
            "wd168",
            |_| Ok(vec![]),
            || Box::new(RecordedSource(calls.clone())),
        )
        .unwrap();
        assert_eq!(*calls.lock().unwrap(), ["data", "relative", "play"]);
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH"]
    fn composed_world_preflights_shipped_graphs_and_keeps_wav_voices_after_track_teardown() {
        use crate::openpal3::combat::{
            effect_instances::EffectGroupIds,
            effect_world::{EffectPlan, EffectWorld, EffectWorldError},
        };
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/flexeff.data")
            .unwrap();
        let catalog = EffectCatalog::read(&bytes).unwrap();
        assert!(matches!(
            EffectPlan::prepare(&catalog, 338),
            Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind))
        ));
        #[cfg(not(vita))]
        assert!(EffectPlan::prepare(&catalog, 379).is_ok());
        let mut bank = CombatAudioBank::default();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut voices = HashMap::new();
        for root in [340, 381] {
            let plan = Rc::new(EffectPlan::prepare(&catalog, root).unwrap());
            let mut world = EffectWorld::new(0.).unwrap();
            let mut ids = EffectGroupIds::default();
            for pass in 0..2 {
                let base = pass as f32 * 256.;
                let group = world.start(&mut ids, plan.clone(), [0.; 3]).unwrap();
                let mut played = 0;
                for elapsed in [
                    0., 0.125, 0.25, 0.5, 1., 2., 4., 8., 16., 32., 64., 128., 256.,
                ] {
                    for cue in world.advance_to(base + elapsed).unwrap() {
                        let voice = bank
                            .play(
                                &cue.name,
                                |name| {
                                    assert_eq!(pass, 0, "A repeated graph must use cached WAVs");
                                    let bytes = vfs.read_to_end(format!("/snd/{name}.wav"))?;
                                    assert_eq!(&bytes[..4], b"RIFF");
                                    Ok(bytes)
                                },
                                || Box::new(RecordedSource(calls.clone())),
                            )
                            .unwrap();
                        if let Some(prior) = voices.insert(cue.name, voice.clone()) {
                            assert!(Rc::ptr_eq(&prior, &voice));
                        }
                        played += 1;
                    }
                }
                assert!(played > 0);
                assert!(!world.group_active(group).unwrap());
                let before = calls.lock().unwrap().clone();
                world.collect_finished();
                world.clear();
                assert_eq!(*calls.lock().unwrap(), before);
            }
        }
        assert!(!calls.lock().unwrap().contains(&"stop"));
        assert!(calls.lock().unwrap().contains(&"restart"));
    }

    struct LoopVoice {
        calls: Arc<Mutex<Vec<String>>>,
        state: AudioSourceState,
        looping: bool,
    }

    impl AudioSource for LoopVoice {
        fn update(&mut self) {}
        fn play(&mut self, looping: bool) {
            self.looping = looping;
            self.state = AudioSourceState::Playing;
            self.calls.lock().unwrap().push(format!("play:{looping}"));
        }
        fn restart(&mut self) {
            self.state = AudioSourceState::Playing;
            self.calls
                .lock()
                .unwrap()
                .push(format!("restart:{}", self.looping));
        }
        fn restart_with_looping(&mut self, looping: bool) {
            self.looping = looping;
            self.state = AudioSourceState::Playing;
            self.calls.lock().unwrap().push(format!("rewind:{looping}"));
        }
        fn pause(&mut self) {
            self.state = AudioSourceState::Paused;
        }
        fn resume(&mut self) {
            self.state = AudioSourceState::Playing;
        }
        fn stop(&mut self) {
            self.state = AudioSourceState::Stopped;
            self.calls.lock().unwrap().push("stop".into());
        }
        fn state(&self) -> AudioSourceState {
            self.state
        }
        fn set_relative(&mut self, relative: bool) {
            assert!(relative);
        }
    }

    impl AudioMemorySource for LoopVoice {
        fn set_data(&mut self, _data: Vec<u8>, _codec: Codec) {}
    }

    #[test]
    fn travel_loop_switches_rewind_one_cached_voice_and_stop_without_reloading() {
        let calls = Arc::new(Mutex::new(vec![]));
        let mut bank = CombatAudioBank::default();
        let source = bank
            .play_with_looping(
                "we011",
                true,
                |_| Ok(vec![]),
                || {
                    Box::new(LoopVoice {
                        calls: calls.clone(),
                        state: AudioSourceState::Stopped,
                        looping: false,
                    })
                },
            )
            .unwrap();
        let same = bank
            .play_with_looping(
                "we011",
                true,
                |_| panic!("cached voice must not reload"),
                || panic!("cached voice must not allocate"),
            )
            .unwrap();
        assert!(Rc::ptr_eq(&source, &same));
        bank.stop("we011");
        assert_eq!(source.borrow().state(), AudioSourceState::Stopped);
        let same = bank
            .play_with_looping(
                "we011",
                false,
                |_| panic!("loop switch must not reload"),
                || panic!("loop switch must not allocate"),
            )
            .unwrap();
        assert!(Rc::ptr_eq(&source, &same));
        assert_eq!(source.borrow().state(), AudioSourceState::Playing);
        bank.stop("missing");
        bank.stop("we011");
        assert_eq!(
            *calls.lock().unwrap(),
            ["play:true", "restart:true", "stop", "rewind:false", "stop"]
        );
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH, OpenAL and silent ALSOFT_DRIVERS=null"]
    fn original_combat_wavs_play_loop_restart_and_stop_on_real_silent_backend() {
        use common::store_ext::StoreExt2;
        use radiance::audio::{AudioEngine, OpenAlAudioEngine};
        assert_eq!(std::env::var("ALSOFT_DRIVERS").unwrap(), "null");
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
        let engine = OpenAlAudioEngine::new();
        engine.set_master_volume(0.);
        let mut bank = CombatAudioBank::default();
        for name in [
            "we011", "we011b", "we012", "we014", "wd020", "wd023", "wd024", "wd025", "wd026",
            "wd027", "wd028", "wd029", "wd030", "we015", "we016", "we017", "we018", "we019",
            "we020",
        ] {
            let voice = bank
                .play_with_looping(
                    name,
                    true,
                    |name| vfs.read_to_end(format!("/snd/{name}.wav")),
                    || engine.create_source(),
                )
                .unwrap();
            assert_eq!(voice.borrow().state(), AudioSourceState::Playing);
            bank.stop(name);
            assert_eq!(voice.borrow().state(), AudioSourceState::Stopped);
            let restarted = bank
                .play_with_looping(
                    name,
                    false,
                    |_| panic!("cached WAV must not reload"),
                    || panic!("cached voice must not reallocate"),
                )
                .unwrap();
            assert!(Rc::ptr_eq(&voice, &restarted));
            assert_eq!(restarted.borrow().state(), AudioSourceState::Playing);
            bank.stop(name);
            assert_eq!(restarted.borrow().state(), AudioSourceState::Stopped);
        }
    }

    fn track(duration: f32) -> EffectTrack {
        let mut words = [0; 31];
        words[0] = 146.0f32.to_bits();
        words[2] = 168.0f32.to_bits();
        words[3] = 1.2f32.to_bits();
        words[19] = duration.to_bits();
        words[22] = 1;
        EffectTrack { words }
    }

    #[test]
    fn audio_offsets_follow_track_activation_and_each_cue_is_consumed_once() {
        let mut audio = AudioPlayback::new("wd".into(), 0.0).unwrap();
        audio.queue(&track(5.0)).unwrap();
        assert!(audio.advance_to(0.125).unwrap().is_empty());
        assert_eq!(
            audio.advance_to(0.25).unwrap(),
            vec![AudioCue {
                name: "wd146".into()
            }]
        );
        assert!(audio.advance_to(1.0).unwrap().is_empty());
        assert_eq!(
            audio.advance_to(2.0).unwrap(),
            vec![AudioCue {
                name: "wd168".into()
            }]
        );
        assert!(audio.advance_to(2.0).unwrap().is_empty());
        assert!(audio.advance_to(3.0).unwrap().is_empty());
    }

    #[test]
    fn expired_tracks_do_not_emit_late_cues_or_retry_failed_playback() {
        let mut audio = AudioPlayback::new("wd".into(), 0.0).unwrap();
        audio.queue(&track(0.5)).unwrap();
        audio.advance_to(0.125).unwrap();
        let failed_cue = audio.advance_to(0.25).unwrap();
        assert_eq!(failed_cue.len(), 1);
        // Leaving this request unplayed must not cause a later retry.
        assert!(audio.advance_to(1.0).unwrap().is_empty());
        assert!(audio.advance_to(3.0).unwrap().is_empty());
        assert!(audio.finished());
    }

    #[test]
    fn invalid_clock_and_parameters_leave_audio_admission_unchanged() {
        let mut audio = AudioPlayback::new("wd".into(), 0.0).unwrap();
        let mut invalid = track(1.0);
        invalid.words[0] = f32::NAN.to_bits();
        assert_eq!(audio.queue(&invalid), Err(PlaybackError::InvalidParameters));
        assert_eq!(audio.queue(&track(1.0)).unwrap(), 0);
        audio.advance_to(0.125).unwrap();
        assert_eq!(audio.advance_to(0.0), Err(PlaybackError::InvalidClock));
        assert_eq!(audio.advance_to(0.25).unwrap().len(), 1);
    }

    #[test]
    #[ignore = "requires PAL3_AUDIO_PLAYBACK_ORACLE"]
    fn original_audio_track_delays_filenames_abort_and_consumption_match() {
        let path = std::env::var("PAL3_AUDIO_PLAYBACK_ORACLE").expect("PAL3_AUDIO_PLAYBACK_ORACLE");
        let fixtures: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for case in fixtures["cases"].as_array().unwrap() {
            let mut audio = AudioPlayback::new(
                case["prefix"].as_str().unwrap().into(),
                case["admission_time"].as_f64().unwrap() as f32,
            )
            .unwrap();
            for (index, input) in case["tracks"].as_array().unwrap().iter().enumerate() {
                let track = EffectTrack {
                    words: std::array::from_fn(|word| input[word].as_u64().unwrap() as u32),
                };
                let result = audio.queue(&track);
                if case["slots"][index] == -1 {
                    assert_eq!(result, Err(PlaybackError::QueueFull));
                } else {
                    assert_eq!(
                        result.unwrap(),
                        case["slots"][index].as_u64().unwrap() as usize
                    );
                }
            }
            for (tick, (time, expected)) in case["times"]
                .as_array()
                .unwrap()
                .iter()
                .zip(case["snapshots"].as_array().unwrap())
                .enumerate()
            {
                if case["abort_at"].as_i64().unwrap() == tick as i64 {
                    audio.abort();
                }
                let cues = audio.advance_to(time.as_f64().unwrap() as f32).unwrap();
                let expected_cues = expected["events"].as_array().unwrap();
                assert_eq!(cues.len(), expected_cues.len(), "tick {tick}: {case}");
                for (cue, expected) in cues.iter().zip(expected_cues) {
                    assert_eq!(
                        cue.name,
                        expected["name"].as_str().unwrap(),
                        "tick {tick}: {case}"
                    );
                }
                assert_eq!(
                    audio.finished(),
                    expected["ended"].as_bool().unwrap(),
                    "tick {tick}: {case}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires original assets and OpenAL (use ALSOFT_DRIVERS=null for silent validation)"]
    fn original_poison_audio_tracks_play_through_real_wav_backend() {
        use common::store_ext::StoreExt2;
        use radiance::audio::{AudioEngine, AudioSourceState, OpenAlAudioEngine};
        let vfs = packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH"),
            None,
        );
        let bytes = vfs
            .read_to_end("/basedata/basedata/cbdata/flexeff.data")
            .unwrap();
        let catalog = EffectCatalog::read(&bytes).unwrap();
        let fixtures: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                std::env::var("PAL3_AUDIO_PLAYBACK_ORACLE").expect("PAL3_AUDIO_PLAYBACK_ORACLE"),
            )
            .unwrap(),
        )
        .unwrap();
        for expected in fixtures["prefixes"].as_array().unwrap() {
            let template = catalog
                .template(expected["template_id"].as_u64().unwrap() as u32)
                .unwrap();
            assert_eq!(
                template.audio_prefix.as_deref(),
                expected["prefix"].as_str()
            );
        }
        let engine = OpenAlAudioEngine::new();
        engine.set_master_volume(0.0);
        let mut bank = CombatAudioBank::default();
        for (effect, expected_names) in
            [(338, vec!["wd146"]), (379, vec!["wd168", "wd177", "wd168"])]
        {
            let object = &catalog.effect(effect).unwrap().objects[1];
            let mut audio = AudioPlayback::from_object(&catalog, object, 0.0).unwrap();
            let mut names = Vec::new();
            for time in [0.125, 0.25, 2.0] {
                for cue in audio.advance_to(time).unwrap() {
                    let source = bank
                        .play(
                            &cue.name,
                            |name| vfs.read_to_end(format!("/snd/{name}.wav")),
                            || engine.create_source(),
                        )
                        .unwrap();
                    assert_eq!(source.borrow().state(), AudioSourceState::Playing);
                    source.borrow_mut().stop();
                    names.push(cue.name);
                }
            }
            assert_eq!(names, expected_names);
        }
    }
}
