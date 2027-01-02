use fileformats::swd5::mapsdat::MapMusic;
use radiance::audio::{AudioEngine, AudioMemorySource, AudioSourceState, Codec};

use super::super::asset_loader::AssetLoader;

struct Cue {
    id: i32,
    plays: u32,
    fade_on_map_change: bool,
    data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use radiance::audio::{AudioSource, SoftwareAudioEngine};

    use super::*;

    struct TestSource(AudioSourceState);

    impl AudioSource for TestSource {
        fn update(&mut self) {}
        fn play(&mut self, _: bool) {
            self.0 = AudioSourceState::Playing;
        }
        fn restart(&mut self) {
            self.play(false);
        }
        fn pause(&mut self) {
            self.0 = AudioSourceState::Paused;
        }
        fn resume(&mut self) {
            self.play(false);
        }
        fn stop(&mut self) {
            self.0 = AudioSourceState::Stopped;
        }
        fn state(&self) -> AudioSourceState {
            self.0
        }
    }

    impl AudioMemorySource for TestSource {
        fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
    }

    fn test_music() -> Music {
        let engine = SoftwareAudioEngine::new_headless(48_000);
        let mut music = Music::new(&engine, crate::GameType::SWDCF);
        music.story.source = Box::new(TestSource(AudioSourceState::Stopped));
        music.scene.source = Box::new(TestSource(AudioSourceState::Stopped));
        music
    }

    fn cue(id: i32) -> Cue {
        Cue {
            id,
            plays: 1,
            fade_on_map_change: true,
            data: Vec::new(),
        }
    }

    #[test]
    fn story_priority_and_queued_replacement_preserve_the_latest_scene() {
        let mut music = test_music();
        let load = |_| Ok(Vec::new());
        let map = |first, second| MapMusic {
            first,
            second,
            mode: 1,
        };
        music.enter_map(Some(map(3, 4)));
        music.update(load, 0., 1.);
        assert_eq!(music.scene.current, Some((3, false)));

        music.scene.source.stop();
        music.enter_map(Some(map(3, 4)));
        music.update(load, 0., 1.);
        assert_eq!(music.scene.current, Some((4, false)));

        music.story.request(cue(10), 1.);
        music.update(load, 0.5, 1.);
        assert_eq!(music.scene.current, Some((4, false)));

        music.enter_map(Some(map(7, 8)));
        music.story.request(cue(11), 1.);
        music.story.request(cue(12), 1.);
        music.update(load, 0.5, 1.);
        assert_eq!(music.story_id(), Some(10));
        assert_eq!(music.scene.current, None);

        music.update(load, 0.5, 1.);
        assert_eq!(music.story_id(), Some(12));
        assert_eq!(music.scene.current, None);

        music.story_off(true, false);
        music.update(load, 0., 1.);
        assert_eq!(music.story_id(), None);
        assert_eq!(music.scene.current, Some((7, false)));
    }

    #[test]
    fn immediate_stop_cancels_queued_story_music_without_resuming_scene() {
        let mut music = test_music();
        music.enter_map(Some(MapMusic {
            first: 3,
            second: 3,
            mode: 1,
        }));
        music.story.request(cue(10), 1.);
        music.story_off(true, true);
        music.story.request(cue(11), 1.);
        music.story_off(false, false);
        music.update(|_| panic!("must not reload scene music"), 2., 1.);
        assert_eq!(music.story_id(), None);
        assert_eq!(music.scene.current, None);
    }
}

impl Cue {
    fn load(
        load: impl FnOnce(i32) -> anyhow::Result<Vec<u8>>,
        id: i32,
        plays: u32,
        fade_on_map_change: bool,
    ) -> Option<Self> {
        match load(id) {
            Ok(data) => Some(Self {
                id,
                plays,
                fade_on_map_change,
                data,
            }),
            Err(error) => {
                log::warn!("Cannot play SWD music cue {id}: {error:#}");
                None
            }
        }
    }
}

struct Slot {
    source: Box<dyn AudioMemorySource>,
    current: Option<(i32, bool)>,
    fade: Option<(f32, f32)>,
    pending: Option<Cue>,
}

impl Slot {
    fn new(engine: &dyn AudioEngine) -> Self {
        Self {
            source: engine.create_source(),
            current: None,
            fade: None,
            pending: None,
        }
    }

    fn start(&mut self, cue: Cue, volume: f32) {
        log::debug!(
            "Starting SWD music cue {} (play count {})",
            cue.id,
            cue.plays
        );
        self.current = Some((cue.id, cue.fade_on_map_change));
        self.source.set_gain(volume);
        self.source.set_data(cue.data, Codec::Mp3);
        self.source.restart_with_count(cue.plays);
    }

    fn request(&mut self, cue: Cue, volume: f32) {
        if self.fade.is_some() {
            self.pending = Some(cue);
        } else {
            self.start(cue, volume);
        }
    }

    fn stop(&mut self) {
        self.source.stop();
        self.current = None;
        self.fade = None;
        self.pending = None;
    }

    fn fade_out(&mut self, seconds: f32) {
        if self.current.is_some() {
            self.fade.get_or_insert((seconds, seconds));
        }
    }

    fn update(&mut self, delta: f32, volume: f32) {
        let gain = if let Some((remaining, duration)) = &mut self.fade {
            *remaining -= delta.max(0.);
            if *remaining <= 0. {
                let pending = self.pending.take();
                self.stop();
                if let Some(cue) = pending {
                    self.start(cue, volume);
                }
                return;
            }
            *remaining / *duration
        } else {
            1.
        };
        self.source.set_gain(gain * volume);
        self.source.update();
        if self.source.state() == AudioSourceState::Stopped && self.fade.is_none() {
            self.current = None;
        }
    }
}

pub(super) struct Music {
    story: Slot,
    scene: Slot,
    scene_cues: Option<[u16; 2]>,
    next_scene_cue: usize,
    scene_suspended: bool,
    story_fade_sec: f32,
}

impl Music {
    pub(super) fn new(engine: &dyn AudioEngine, game: crate::GameType) -> Self {
        Self {
            story: Slot::new(engine),
            scene: Slot::new(engine),
            scene_cues: None,
            next_scene_cue: 0,
            scene_suspended: false,
            story_fade_sec: if game == crate::GameType::SWD5 {
                0.
            } else {
                1.
            },
        }
    }

    pub(super) fn story_id(&self) -> Option<i32> {
        self.story.current.map(|(id, _)| id)
    }

    pub(super) fn play_story(
        &mut self,
        loader: &AssetLoader,
        id: i32,
        plays: u32,
        fade_on_map_change: bool,
        volume: f32,
    ) {
        if let Some(cue) = Cue::load(|id| loader.load_music(id), id, plays, fade_on_map_change) {
            self.story.request(cue, volume);
            self.scene_suspended = false;
        }
    }

    pub(super) fn story_off(&mut self, story_only: bool, fade: bool) {
        if !story_only && (!fade || self.story_fade_sec == 0.) {
            self.scene.stop();
            self.scene_suspended = true;
            self.story.stop();
        } else if fade {
            self.story.fade_out(self.story_fade_sec);
        } else {
            self.story.stop();
        }
    }

    pub(super) fn scene_off(&mut self, fade: bool) {
        self.next_scene_cue = 0;
        if fade {
            self.scene.fade_out(1.);
        } else {
            self.scene.stop();
        }
    }

    pub(super) fn enter_map(&mut self, record: Option<MapMusic>) {
        if self.story.current.is_some_and(|(_, auto_fade)| auto_fade) {
            self.story.fade_out(self.story_fade_sec);
        }
        let cues = record.and_then(|record| match record.mode {
            0 => None,
            1 if record.first == 0 => None,
            1 => Some([record.first, record.second]),
            mode => {
                log::warn!("Unsupported SWD scene music mode {mode}");
                None
            }
        });
        if cues != self.scene_cues {
            self.scene_off(true);
            self.scene_cues = cues;
        }
        self.scene_suspended = false;
    }

    pub(super) fn reset(&mut self) {
        self.story.stop();
        self.scene.stop();
        self.scene_cues = None;
        self.next_scene_cue = 0;
        self.scene_suspended = false;
    }

    pub(super) fn update(
        &mut self,
        load: impl FnOnce(i32) -> anyhow::Result<Vec<u8>>,
        delta: f32,
        volume: f32,
    ) {
        self.story.update(delta, volume);
        if self.story.current.is_some() {
            self.scene_off(true);
        }
        self.scene.update(delta, volume);

        if self.story.current.is_none()
            && self.scene.current.is_none()
            && !self.scene_suspended
            && let Some(cues) = self.scene_cues
        {
            let id = cues[self.next_scene_cue];
            let plays = u32::from(cues[0] != cues[1]);
            if let Some(cue) = Cue::load(load, i32::from(id), plays, false) {
                self.scene.start(cue, volume);
                self.next_scene_cue ^= 1;
            } else {
                self.scene_suspended = true;
            }
        }
    }
}
