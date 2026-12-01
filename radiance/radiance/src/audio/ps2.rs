use super::{
    AudioCustomDecoderSource, AudioEngine, AudioMemorySource, AudioSource, AudioSourceState, Codec,
    Decoder,
};

pub struct Ps2AudioEngine;

impl Ps2AudioEngine {
    pub fn new() -> Self {
        Self
    }
}

impl AudioEngine for Ps2AudioEngine {
    fn create_source(&self) -> Box<dyn AudioMemorySource> {
        Box::new(Ps2AudioSource)
    }

    fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource> {
        Box::new(Ps2AudioSource)
    }
}

struct Ps2AudioSource;

impl AudioSource for Ps2AudioSource {
    fn update(&mut self) {}

    fn play(&mut self, _looping: bool) {}

    fn restart(&mut self) {}

    fn pause(&mut self) {}

    fn resume(&mut self) {}

    fn stop(&mut self) {}

    fn state(&self) -> AudioSourceState {
        AudioSourceState::Stopped
    }
}

impl AudioMemorySource for Ps2AudioSource {
    fn set_data(&mut self, _data: Vec<u8>, _codec_hint: Codec) {}
}

impl AudioCustomDecoderSource for Ps2AudioSource {
    fn set_decoder(&mut self, _reader: Box<dyn Decoder>) {}
}
