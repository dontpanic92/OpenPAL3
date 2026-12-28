use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};

use super::{AudioEngine, AudioMemorySource, AudioSource, AudioSourceState, Codec};

/// Logical output bus / channel for audio sources.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum AudioChannel {
    /// Unattenuated by sub-channel gains (scaled only by master volume).
    #[default]
    Master,
    Music,
    Sound,
}

/// Thread-safe per-channel linear gain controls (`[0.0, 1.0]`).
pub struct AudioMix {
    music: AtomicU32,
    music_muted: AtomicBool,
    sound: AtomicU32,
}

impl AudioMix {
    pub fn new(music: f32, sound: f32) -> Self {
        Self {
            music: AtomicU32::new(sanitize_volume(music, 1.0).to_bits()),
            music_muted: AtomicBool::new(false),
            sound: AtomicU32::new(sanitize_volume(sound, 1.0).to_bits()),
        }
    }

    pub fn music(&self) -> f32 {
        f32::from_bits(self.music.load(Ordering::Relaxed))
    }

    pub fn sound(&self) -> f32 {
        f32::from_bits(self.sound.load(Ordering::Relaxed))
    }

    /// Silence the music bus without changing its configured volume.
    pub fn set_music_muted(&self, muted: bool) {
        self.music_muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_music(&self, volume: f32) -> bool {
        let Some(volume) = bounded_volume(volume) else {
            return false;
        };
        self.music.store(volume.to_bits(), Ordering::Relaxed);
        true
    }

    pub fn set_sound(&self, volume: f32) -> bool {
        let Some(volume) = bounded_volume(volume) else {
            return false;
        };
        self.sound.store(volume.to_bits(), Ordering::Relaxed);
        true
    }

    pub fn volume(&self, channel: AudioChannel) -> f32 {
        match channel {
            AudioChannel::Master => 1.0,
            AudioChannel::Music => self.music(),
            AudioChannel::Sound => self.sound(),
        }
    }

    pub(super) fn output_gain(&self, channel: AudioChannel) -> f32 {
        if channel == AudioChannel::Music && self.music_muted.load(Ordering::Relaxed) {
            0.0
        } else {
            self.volume(channel)
        }
    }

    pub fn set_volume(&self, channel: AudioChannel, volume: f32) -> bool {
        match channel {
            AudioChannel::Master => bounded_volume(volume).is_some(),
            AudioChannel::Music => self.set_music(volume),
            AudioChannel::Sound => self.set_sound(volume),
        }
    }
}

impl Default for AudioMix {
    fn default() -> Self {
        Self::new(1.0, 1.0)
    }
}

/// Wraps an [`AudioMemorySource`] so its gain is multiplied by the bus output gain
/// whenever the backend does not provide native channel mixing (e.g. stub/mock
/// [`super::AudioEngine`] implementations in tests).
pub fn mixed_source(
    source: Box<dyn AudioMemorySource>,
    mix: Arc<AudioMix>,
    channel: AudioChannel,
) -> Box<dyn AudioMemorySource> {
    Box::new(MixedAudioSource::new(source, mix, channel))
}

/// Create an [`AudioMemorySource`] routed through `channel` using `mix`.
///
/// When `engine` natively owns `mix` (`engine.audio_mix()` points to the same
/// [`AudioMix`]), this returns a native source from
/// [`AudioEngine::create_source_for_channel`] so channel gain is applied live
/// on the audio thread with zero wrapper overhead. Otherwise it falls back to
/// [`mixed_source`] so mock/custom backends still honour `mix`.
pub fn create_mixed_source(
    engine: &dyn AudioEngine,
    mix: &Arc<AudioMix>,
    channel: AudioChannel,
) -> Box<dyn AudioMemorySource> {
    if engine
        .audio_mix()
        .is_some_and(|engine_mix| Arc::ptr_eq(&engine_mix, mix))
    {
        engine.create_source_for_channel(channel)
    } else {
        mixed_source(engine.create_source(), mix.clone(), channel)
    }
}

fn sanitize_volume(volume: f32, fallback: f32) -> f32 {
    bounded_volume(volume).unwrap_or(fallback)
}

fn bounded_volume(volume: f32) -> Option<f32> {
    volume.is_finite().then(|| volume.clamp(0.0, 1.0))
}

struct MixedAudioSource {
    source: Box<dyn AudioMemorySource>,
    mix: Arc<AudioMix>,
    channel: AudioChannel,
    source_gain: f32,
    applied_gain: f32,
}

impl MixedAudioSource {
    fn new(source: Box<dyn AudioMemorySource>, mix: Arc<AudioMix>, channel: AudioChannel) -> Self {
        let mut mixed = Self {
            source,
            mix,
            channel,
            source_gain: 1.0,
            applied_gain: f32::NAN,
        };
        mixed.apply_gain();
        mixed
    }

    fn apply_gain(&mut self) {
        let gain = self.source_gain * self.mix.output_gain(self.channel);
        if gain != self.applied_gain {
            self.source.set_gain(gain);
            self.applied_gain = gain;
        }
    }
}

impl AudioSource for MixedAudioSource {
    fn update(&mut self) {
        self.apply_gain();
        self.source.update();
    }

    fn play(&mut self, looping: bool) {
        self.apply_gain();
        self.source.play(looping);
    }

    fn restart(&mut self) {
        self.apply_gain();
        self.source.restart();
    }

    fn restart_with_looping(&mut self, looping: bool) {
        self.apply_gain();
        self.source.restart_with_looping(looping);
    }

    fn restart_with_count(&mut self, count: u32) {
        self.apply_gain();
        self.source.restart_with_count(count);
    }

    fn pause(&mut self) {
        self.source.pause();
    }

    fn resume(&mut self) {
        self.source.resume();
    }

    fn stop(&mut self) {
        self.source.stop();
    }

    fn state(&self) -> AudioSourceState {
        self.source.state()
    }

    fn mixed_pass_position(&self) -> Option<std::time::Duration> {
        self.source.mixed_pass_position()
    }

    fn set_channel(&mut self, channel: AudioChannel) {
        self.channel = channel;
        self.apply_gain();
    }

    fn set_position(&mut self, position: [f32; 3]) {
        self.apply_gain();
        self.source.set_position(position);
    }

    fn set_gain(&mut self, gain: f32) {
        if gain.is_finite() {
            self.source_gain = gain.max(0.0);
        }
        self.apply_gain();
    }

    fn set_relative(&mut self, relative: bool) {
        self.source.set_relative(relative);
    }

    fn set_reference_distance(&mut self, distance: f32) {
        self.source.set_reference_distance(distance);
    }

    fn set_rolloff_factor(&mut self, factor: f32) {
        self.source.set_rolloff_factor(factor);
    }

    fn set_max_distance(&mut self, distance: f32) {
        self.source.set_max_distance(distance);
    }
}

impl AudioMemorySource for MixedAudioSource {
    fn set_data(&mut self, data: Vec<u8>, codec_hint: Codec) {
        self.source.set_data(data, codec_hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeState {
        gains: Vec<f32>,
        state: Option<AudioSourceState>,
        counts: Vec<u32>,
    }

    struct FakeSource(Arc<Mutex<FakeState>>);

    impl AudioSource for FakeSource {
        fn update(&mut self) {}
        fn play(&mut self, _looping: bool) {
            self.0.lock().unwrap().state = Some(AudioSourceState::Playing);
        }
        fn restart(&mut self) {}
        fn restart_with_count(&mut self, count: u32) {
            let mut state = self.0.lock().unwrap();
            state.counts.push(count);
            state.state = Some(AudioSourceState::Playing);
        }
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn stop(&mut self) {
            self.0.lock().unwrap().state = Some(AudioSourceState::Stopped);
        }
        fn state(&self) -> AudioSourceState {
            self.0
                .lock()
                .unwrap()
                .state
                .unwrap_or(AudioSourceState::Stopped)
        }
        fn set_gain(&mut self, gain: f32) {
            self.0.lock().unwrap().gains.push(gain);
        }
    }

    impl AudioMemorySource for FakeSource {
        fn set_data(&mut self, _data: Vec<u8>, _codec_hint: Codec) {}
    }

    fn fake() -> (Box<dyn AudioMemorySource>, Arc<Mutex<FakeState>>) {
        let state = Arc::new(Mutex::new(FakeState::default()));
        (Box::new(FakeSource(state.clone())), state)
    }

    #[test]
    fn channel_mix_is_independent_for_current_and_future_sources() {
        let mix = Arc::new(AudioMix::default());
        let (music, music_state) = fake();
        let (sound, sound_state) = fake();
        let mut music = mixed_source(music, mix.clone(), AudioChannel::Music);
        let mut sound = mixed_source(sound, mix.clone(), AudioChannel::Sound);

        assert!(mix.set_music(0.25));
        music.update();
        sound.update();
        assert_eq!(music_state.lock().unwrap().gains.last(), Some(&0.25));
        assert_eq!(sound_state.lock().unwrap().gains.last(), Some(&1.0));

        assert!(mix.set_sound(0.6));
        sound.update();
        let (future, future_state) = fake();
        let _future = mixed_source(future, mix, AudioChannel::Sound);
        assert_eq!(sound_state.lock().unwrap().gains.last(), Some(&0.6));
        assert_eq!(future_state.lock().unwrap().gains.last(), Some(&0.6));
    }

    #[test]
    fn channel_mix_multiplies_transient_source_gain() {
        let mix = Arc::new(AudioMix::new(0.5, 1.0));
        let (source, state) = fake();
        let mut source = mixed_source(source, mix.clone(), AudioChannel::Music);

        source.set_gain(0.4);
        assert_eq!(state.lock().unwrap().gains.last(), Some(&0.2));
        mix.set_music_muted(true);
        source.update();
        assert_eq!(state.lock().unwrap().gains.last(), Some(&0.));
        assert!(mix.set_music(0.25));
        source.set_gain(0.8);
        assert_eq!(state.lock().unwrap().gains.last(), Some(&0.));
        mix.set_music_muted(false);
        source.update();
        assert_eq!(state.lock().unwrap().gains.last(), Some(&0.2));
    }

    #[test]
    fn counted_restarts_preserve_repeat_counts_and_refresh_channel_gain() {
        let mix = Arc::new(AudioMix::new(1.0, 0.5));
        let (source, state) = fake();
        let mut source = mixed_source(source, mix.clone(), AudioChannel::Sound);
        source.restart_with_count(3);
        assert!(mix.set_sound(0.25));
        source.restart_with_count(0);
        source.restart_with_count(u32::MAX - 1);
        let state = state.lock().unwrap();
        assert_eq!(state.counts, [3, 0, u32::MAX - 1]);
        assert_eq!(state.gains, [0.5, 0.25]);
        assert_eq!(state.state, Some(AudioSourceState::Playing));
    }

    #[test]
    fn non_finite_channel_values_are_rejected_without_changing_mix() {
        let mix = AudioMix::new(0.3, 0.7);
        assert!(!mix.set_music(f32::NAN));
        assert!(!mix.set_sound(f32::INFINITY));
        assert_eq!(mix.music(), 0.3);
        assert_eq!(mix.sound(), 0.7);
    }
}
