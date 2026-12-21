use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use common::store_ext::StoreExt2;
use mini_fs::MiniFs;
use radiance::audio::{AudioEngine, AudioMemorySource, AudioSourceState, Codec};

pub(super) const PREQUEL_TITLE_TRACK: u32 = 299;
const HARBOR_WAVE_SOUND: u32 = 1106;
const HARBOR_WAVE_GAIN: f32 = 0.175;

#[derive(Debug, PartialEq, Eq)]
enum HarborWaveCue {
    Play,
    StopLast,
}

#[derive(Default)]
struct HarborWavePhase(u8);

impl HarborWavePhase {
    fn tick(&mut self, music: Option<u32>) -> Option<HarborWaveCue> {
        let phase = self.0;
        // Flag writes are queued: the callback increments the value it read
        // before the earlier reset takes effect, keeping the five-tick phase.
        self.0 = (phase + 1) % 5;
        match music {
            Some(PREQUEL_TITLE_TRACK) if phase == 1 => Some(HarborWaveCue::Play),
            Some(PREQUEL_TITLE_TRACK) => None,
            _ => Some(HarborWaveCue::StopLast),
        }
    }
}

struct HarborAmbience {
    phase: HarborWavePhase,
    waves: Vec<Box<dyn AudioMemorySource>>,
}

pub struct MenuAudio {
    vfs: Rc<MiniFs>,
    engine: Rc<dyn AudioEngine>,
    sound_paths: HashMap<u32, String>,
    music_paths: HashMap<u32, String>,
    sounds: RefCell<Vec<Box<dyn AudioMemorySource>>>,
    #[cfg(all(test, windows))]
    ui_sound_starts: Cell<usize>,
    bgm: RefCell<Option<Box<dyn AudioMemorySource>>>,
    music_id: Cell<Option<u32>>,
    harbor: RefCell<Option<HarborAmbience>>,
}

impl MenuAudio {
    pub fn new(vfs: Rc<MiniFs>, engine: Rc<dyn AudioEngine>, has_prequel_harbor: bool) -> Self {
        Self {
            sound_paths: read_path_list(&vfs, "/Config/Data/sound.lst"),
            music_paths: read_path_list(&vfs, "/Config/Data/music.lst"),
            vfs,
            engine,
            sounds: RefCell::new(Vec::new()),
            #[cfg(all(test, windows))]
            ui_sound_starts: Cell::new(0),
            bgm: RefCell::new(None),
            music_id: Cell::new(None),
            harbor: RefCell::new(has_prequel_harbor.then(|| HarborAmbience {
                phase: HarborWavePhase::default(),
                waves: Vec::new(),
            })),
        }
    }

    pub fn play_sound(&self, id: u32) {
        if let Some(mut source) = self.sound_source(id) {
            source.play(false);
            self.sounds.borrow_mut().push(source);
            #[cfg(all(test, windows))]
            self.ui_sound_starts.set(self.ui_sound_starts.get() + 1);
        }
    }

    fn sound_source(&self, id: u32) -> Option<Box<dyn AudioMemorySource>> {
        let Some(path) = self.sound_paths.get(&id) else {
            log::warn!("PAL5 start menu: unknown sound id {id}");
            return None;
        };
        let Ok(data) = self.vfs.read_to_end(format!("/Sound/{path}")) else {
            log::warn!("PAL5 start menu: failed to load sound {id} at {path}");
            return None;
        };
        let mut source = self.engine.create_source();
        source.set_data(data, Codec::Wav);
        Some(source)
    }

    pub fn play_music(&self, id: u32) {
        let Some(path) = self.music_paths.get(&id) else {
            log::warn!("PAL5 start menu: unknown music id {id}");
            return;
        };
        let Ok(data) = self.vfs.read_to_end(format!("/Music/{path}")) else {
            log::warn!("PAL5 start menu: failed to load music {id} at {path}");
            return;
        };
        let codec = if path.to_ascii_lowercase().ends_with(".wav") {
            Codec::Wav
        } else {
            Codec::Mp3
        };
        let mut source = self.engine.create_source();
        source.set_data(data, codec);
        source.play(true);
        *self.bgm.borrow_mut() = Some(source);
        self.music_id.set(Some(id));
        log::debug!("PAL5 start menu: playing music {id}");
    }

    pub(super) fn play_music_if_changed(&self, id: u32) {
        if self.music_id.get() != Some(id) {
            self.play_music(id);
        }
    }

    pub fn stop_music(&self) {
        self.music_id.set(None);
        if let Some(source) = self.bgm.borrow_mut().as_mut() {
            source.stop();
        }
    }

    pub fn set_music_gain(&self, gain: f32) {
        if let Some(source) = self.bgm.borrow_mut().as_mut() {
            source.set_gain(gain);
        }
    }

    pub fn stop_latest_wave(&self) {
        if let Some(mut wave) = self
            .harbor
            .borrow_mut()
            .as_mut()
            .and_then(|harbor| harbor.waves.pop())
        {
            wave.stop();
        }
    }

    pub fn has_music(&self, id: u32) -> bool {
        self.music_paths
            .get(&id)
            .is_some_and(|path| self.vfs.exists(&format!("/Music/{path}")))
    }

    #[cfg(all(test, windows))]
    pub(super) fn music_id(&self) -> Option<u32> {
        self.music_id.get()
    }

    #[cfg(all(test, windows))]
    pub(super) fn music_source_address(&self) -> Option<*const ()> {
        self.bgm
            .borrow()
            .as_deref()
            .map(|source| std::ptr::from_ref(source).cast())
    }

    #[cfg(all(test, windows))]
    pub(super) fn ui_sound_starts(&self) -> usize {
        self.ui_sound_starts.get()
    }

    pub fn take_music(&self) -> Option<Box<dyn AudioMemorySource>> {
        self.music_id.set(None);
        self.bgm.borrow_mut().take()
    }

    pub fn restore_music(&self, source: Box<dyn AudioMemorySource>) {
        self.music_id.set(None);
        *self.bgm.borrow_mut() = Some(source);
    }

    pub fn update(&self) {
        update_sounds(&mut self.sounds.borrow_mut());
        if let Some(source) = self.bgm.borrow_mut().as_mut() {
            source.update();
        }
        if let Some(harbor) = self.harbor.borrow_mut().as_mut() {
            update_sounds(&mut harbor.waves);
        }
    }

    pub(super) fn tick_harbor_wave(&self) {
        let mut harbor = self.harbor.borrow_mut();
        let Some(harbor) = harbor.as_mut() else {
            return;
        };
        match harbor.phase.tick(self.music_id.get()) {
            Some(HarborWaveCue::Play) => {
                if let Some(mut wave) = self.sound_source(HARBOR_WAVE_SOUND) {
                    wave.set_gain(HARBOR_WAVE_GAIN);
                    wave.play(false);
                    harbor.waves.push(wave);
                    log::debug!("PAL5Q title harbor: playing wave sound {HARBOR_WAVE_SOUND}");
                }
            }
            Some(HarborWaveCue::StopLast) => {
                if let Some(mut wave) = harbor.waves.pop() {
                    wave.stop();
                    log::debug!("PAL5Q title harbor: stopped latest wave sound");
                }
            }
            None => {}
        }
    }

    pub fn stop_all(&self) {
        for sound in self.sounds.borrow_mut().iter_mut() {
            sound.stop();
        }
        self.sounds.borrow_mut().clear();
        if let Some(harbor) = self.harbor.borrow_mut().as_mut() {
            for mut wave in harbor.waves.drain(..) {
                wave.stop();
            }
            harbor.phase = HarborWavePhase::default();
        }
        self.stop_music();
        self.bgm.borrow_mut().take();
    }
}

fn update_sounds(sounds: &mut Vec<Box<dyn AudioMemorySource>>) {
    for sound in sounds.iter_mut() {
        sound.update();
    }
    sounds.retain(|sound| sound.state() != AudioSourceState::Stopped);
}

fn read_path_list(vfs: &MiniFs, path: &str) -> HashMap<u32, String> {
    let Ok(bytes) = vfs.read_to_end(path) else {
        return HashMap::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| {
            let (id, path) = line.split_once(',')?;
            Some((id.trim().parse().ok()?, path.trim().replace('\\', "/")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harbor_plays_on_the_second_tick_and_every_five_ticks_after() {
        let mut phase = HarborWavePhase::default();
        let music = Some(PREQUEL_TITLE_TRACK);
        assert_eq!(phase.tick(music), None);
        assert_eq!(phase.tick(music), Some(HarborWaveCue::Play));
        for _ in 0..4 {
            assert_eq!(phase.tick(music), None);
        }
        assert_eq!(phase.tick(music), Some(HarborWaveCue::Play));
    }

    #[test]
    fn alternate_tracks_stop_waves_without_resetting_the_timer_phase() {
        let mut phase = HarborWavePhase::default();
        let music = Some(PREQUEL_TITLE_TRACK);
        assert_eq!(phase.tick(music), None);
        assert_eq!(phase.tick(Some(151)), Some(HarborWaveCue::StopLast));
        assert_eq!(phase.tick(None), Some(HarborWaveCue::StopLast));
        for _ in 0..3 {
            assert_eq!(phase.tick(music), None);
        }
        assert_eq!(phase.tick(music), Some(HarborWaveCue::Play));
    }

    #[test]
    #[ignore = "requires PAL5Q_ASSET_PATH with a local PAL5Q installation"]
    fn installed_prequel_wave_sound_resolves_to_a_wav() {
        let root = std::env::var("PAL5Q_ASSET_PATH").unwrap();
        let vfs = super::super::create_menu_vfs(&root, shared::GameType::PAL5Q);
        let sounds = read_path_list(&vfs, "/Config/Data/sound.lst");
        let wave = vfs
            .read_to_end(format!("/Sound/{}", sounds[&HARBOR_WAVE_SOUND]))
            .unwrap();
        assert!(wave.starts_with(b"RIFF"));
        assert_eq!(&wave[8..12], b"WAVE");
    }
}
