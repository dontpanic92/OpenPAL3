mod decoders;
mod mix;
mod mixer;
#[cfg(all(not(any(target_os = "vita", wgpu_web)), not(ohos)))]
mod sink_cpal;
#[cfg(ohos)]
#[path = "sink_cpal_ohos.rs"]
mod sink_cpal;

use std::sync::Arc;

pub use decoders::mp3_decoded_duration;
pub use decoders::{Decoder, Samples};
pub use mix::{AudioChannel, AudioMix, create_mixed_source, mixed_source};
pub use mixer::{SoftwareAudioEngine, SoftwareMixer, create_decoder};

#[derive(Copy, Clone, PartialEq)]
pub enum Codec {
    Wav,
    Mp3,
    Ogg,
}

pub trait AudioEngine {
    fn create_source(&self) -> Box<dyn AudioMemorySource>;
    fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource>;

    /// Create an [`AudioMemorySource`] routed through `channel`.
    fn create_source_for_channel(&self, channel: AudioChannel) -> Box<dyn AudioMemorySource> {
        let mut source = self.create_source();
        source.set_channel(channel);
        source
    }

    /// Access the engine's live per-channel [`AudioMix`], if natively supported
    /// by this backend (e.g. [`SoftwareAudioEngine`]).
    fn audio_mix(&self) -> Option<Arc<AudioMix>> {
        None
    }

    /// Set a per-channel linear gain in `[0.0, 1.0]`. Returns `false` if the
    /// value is non-finite or the backend does not support channel mixing.
    fn set_channel_volume(&self, _channel: AudioChannel, _volume: f32) -> bool {
        false
    }

    /// Current linear gain for `channel` (`1.0` when unsupported).
    fn channel_volume(&self, _channel: AudioChannel) -> f32 {
        1.0
    }

    /// Set the global master volume applied to all audio output, as a
    /// linear gain in `[0.0, 1.0]` (`1.0` = unattenuated full scale).
    /// The production software-mixer backend scales BGM, SFX, voice, and
    /// video audio uniformly; stub / test backends leave it as a no-op.
    /// Typically called once at startup from the persisted user config.
    fn set_master_volume(&self, _volume: f32) {}

    /// Per-frame tick. The engine implementation walks every live
    /// source it has minted and forwards the tick (refilling drained
    /// streaming queues with fresh decoded samples and honouring
    /// looping at EOF). Default impl is a no-op so stub / test backends
    /// don't need to be aware of it; `SoftwareAudioEngine` overrides it.
    /// `CoreRadianceEngine::update` drives this once per frame.
    fn update(&self, _delta_sec: f32) {}

    /// Update the global listener pose used for 3D spatialization.
    /// `position` is the listener's world position; `forward` and `up`
    /// are its orientation basis vectors (need not be normalized). The
    /// production software-mixer backend forwards this to its listener;
    /// stub / test backends leave it as a no-op. `CoreRadianceEngine`
    /// drives this once per frame from the active scene's camera.
    fn set_listener(&self, _position: [f32; 3], _forward: [f32; 3], _up: [f32; 3]) {}
}

#[derive(PartialEq, Copy, Clone, Debug)]
pub enum AudioSourceState {
    Stopped,
    Playing,
    Paused,
}

pub trait AudioSource: Send + Sync {
    fn update(&mut self);

    fn play(&mut self, looping: bool);
    fn restart(&mut self);
    /// Rewind a cached voice while replacing its loop mode. Backends can
    /// override this to avoid the fallback's intermediate playback.
    fn restart_with_looping(&mut self, looping: bool) {
        self.play(looping);
        self.restart();
    }
    /// Rewind with a total play count; zero repeats indefinitely.
    /// Non-playing backends can use the zero/one fallback.
    fn restart_with_count(&mut self, count: u32) {
        self.restart_with_looping(count == 0);
    }
    fn pause(&mut self);
    fn resume(&mut self);

    fn stop(&mut self);
    fn state(&self) -> AudioSourceState;

    /// Current pass position in the software mix, not on the output device.
    /// Unsupported and exhausted sources return `None`.
    fn mixed_pass_position(&self) -> Option<std::time::Duration> {
        None
    }

    /// 3D spatialization controls. All have default no-op
    /// implementations so non-positional backends (stub / test) and
    /// callers that don't care about spatial audio are unaffected. The
    /// software-mixer backend applies these per source during mixing.
    ///
    /// `set_relative(true)` makes the source position interpreted
    /// relative to the listener (a position of `[0, 0, 0]` then plays
    /// at the listener with no attenuation/panning) — used for
    /// non-spatial nodes such as BGM/UI.
    /// Assign this source to a logical output channel (e.g. `Music`, `Sound`).
    /// Backends that do not support channel mixing leave this as a no-op.
    fn set_channel(&mut self, _channel: AudioChannel) {}

    fn set_position(&mut self, _position: [f32; 3]) {}
    fn set_gain(&mut self, _gain: f32) {}
    fn set_relative(&mut self, _relative: bool) {}
    fn set_reference_distance(&mut self, _distance: f32) {}
    fn set_rolloff_factor(&mut self, _factor: f32) {}
    fn set_max_distance(&mut self, _distance: f32) {}
}

pub trait AudioMemorySource: AudioSource {
    fn set_data(&mut self, data: Vec<u8>, codec_hint: Codec);
}

pub trait AudioCustomDecoderSource: AudioSource {
    fn set_decoder(&mut self, reader: Box<dyn Decoder>);
}

#[cfg(wgpu_web)]
#[path = "sink_web.rs"]
mod sink_cpal;
