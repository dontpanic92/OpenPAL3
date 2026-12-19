use std::{cell::RefCell, collections::HashMap, rc::Rc};

use common::store_ext::StoreExt2;
use mini_fs::MiniFs;
use radiance::audio::{AudioEngine, AudioMemorySource, AudioSourceState, Codec};

pub struct MenuAudio {
    vfs: Rc<MiniFs>,
    engine: Rc<dyn AudioEngine>,
    sound_paths: HashMap<u32, String>,
    music_paths: HashMap<u32, String>,
    sounds: RefCell<Vec<Box<dyn AudioMemorySource>>>,
    bgm: RefCell<Option<Box<dyn AudioMemorySource>>>,
}

impl MenuAudio {
    pub fn new(vfs: Rc<MiniFs>, engine: Rc<dyn AudioEngine>) -> Self {
        Self {
            sound_paths: read_path_list(&vfs, "/Config/Data/sound.lst"),
            music_paths: read_path_list(&vfs, "/Config/Data/music.lst"),
            vfs,
            engine,
            sounds: RefCell::new(Vec::new()),
            bgm: RefCell::new(None),
        }
    }

    pub fn play_sound(&self, id: u32) {
        let Some(path) = self.sound_paths.get(&id) else {
            log::warn!("PAL5 start menu: unknown sound id {id}");
            return;
        };
        let Ok(data) = self.vfs.read_to_end(format!("/Sound/{path}")) else {
            log::warn!("PAL5 start menu: failed to load sound {id} at {path}");
            return;
        };
        let mut source = self.engine.create_source();
        source.set_data(data, Codec::Wav);
        source.play(false);
        self.sounds.borrow_mut().push(source);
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
        log::debug!("PAL5 start menu: playing music {id}");
    }

    pub fn stop_music(&self) {
        if let Some(source) = self.bgm.borrow_mut().as_mut() {
            source.stop();
        }
    }

    pub fn has_music(&self, id: u32) -> bool {
        self.music_paths.contains_key(&id)
    }

    pub fn take_music(&self) -> Option<Box<dyn AudioMemorySource>> {
        self.bgm.borrow_mut().take()
    }

    pub fn restore_music(&self, source: Box<dyn AudioMemorySource>) {
        *self.bgm.borrow_mut() = Some(source);
    }

    pub fn update(&self) {
        let mut sounds = self.sounds.borrow_mut();
        for sound in sounds.iter_mut() {
            sound.update();
        }
        sounds.retain(|sound| sound.state() != AudioSourceState::Stopped);
        if let Some(source) = self.bgm.borrow_mut().as_mut() {
            source.update();
        }
    }

    pub fn stop_all(&self) {
        for sound in self.sounds.borrow_mut().iter_mut() {
            sound.stop();
        }
        self.sounds.borrow_mut().clear();
        self.stop_music();
        self.bgm.borrow_mut().take();
    }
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
