use super::mixer::SoftwareMixer;
use std::{cell::RefCell, sync::Arc};


#[wasm_bindgen::prelude::wasm_bindgen(inline_js = "export function send_audio(samples,rate) { const data=samples.slice(); self.postMessage({type:'audio',data,rate},[data.buffer]); }")]
extern "C" { fn send_audio(samples: &[f32], rate: u32); }

pub struct CpalAudioSink {
    buffer: RefCell<Vec<f32>>,
    remainder: std::cell::Cell<f32>,
}
impl CpalAudioSink {
    pub fn start<F>(make_mixer: F) -> Result<(Arc<SoftwareMixer>, Self), String>
    where
        F: FnOnce(u32) -> Arc<SoftwareMixer>,
    {
        Ok((
            make_mixer(44100),
            Self {
                buffer: RefCell::new(Vec::new()),
                remainder: std::cell::Cell::new(0.),
            },
        ))
    }
    pub fn update(&self, mixer: &SoftwareMixer, delta: f32) {
        let frames = delta.clamp(0., 0.1) * mixer.sample_rate() as f32 + self.remainder.get();
        let count = frames.floor() as usize;
        self.remainder.set(frames - count as f32);
        if count == 0 {
            return;
        }
        let mut buffer = self.buffer.borrow_mut();
        buffer.resize(count * 2, 0.);
        mixer.render_stereo_f32(&mut buffer);
                send_audio(&buffer, mixer.sample_rate());
    }
}
