use super::decoders::{Decoder, OggDecoder, Samples, SymphoniaDecoder, WavDecoder};
use super::{
    AudioChannel, AudioCustomDecoderSource, AudioEngine, AudioMemorySource, AudioMix, AudioSource,
    AudioSourceState, Codec,
};
use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_4;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const PREFILL_CHUNKS: usize = 20;
const I16_TO_F32: f32 = 1.0 / 32768.0;

#[derive(Clone, Copy)]
struct ListenerState {
    position: [f32; 3],
    forward: [f32; 3],
    up: [f32; 3],
    right: [f32; 3],
}

impl Default for ListenerState {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            up: [0.0, 1.0, 0.0],
            right: [1.0, 0.0, 0.0],
        }
    }
}

impl ListenerState {
    fn set(&mut self, position: [f32; 3], forward: [f32; 3], up: [f32; 3]) {
        self.position = position;
        self.forward = forward;
        self.up = up;
        let r = cross(forward, up);
        let len = length(r);
        self.right = if len > 1e-6 {
            [r[0] / len, r[1] / len, r[2] / len]
        } else {
            [1.0, 0.0, 0.0]
        };
    }
}

#[derive(Clone, Copy)]
struct SpatialParams {
    position: [f32; 3],
    gain: f32,
    relative: bool,
    reference_distance: f32,
    rolloff_factor: f32,
    max_distance: f32,
}

impl Default for SpatialParams {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            gain: 1.0,
            relative: false,
            reference_distance: 1.0,
            rolloff_factor: 1.0,
            max_distance: f32::MAX,
        }
    }
}

impl SpatialParams {
    /// Compute `(left_gain, right_gain)` for a mono source or uniform
    /// `(atten * gain, atten * gain)` for a stereo source, matching
    /// OpenAL's `AL_LINEAR_DISTANCE_CLAMPED` distance model.
    fn channel_gains(&self, listener: &ListenerState, channels: usize) -> (f32, f32) {
        let rel = if self.relative {
            self.position
        } else {
            [
                self.position[0] - listener.position[0],
                self.position[1] - listener.position[1],
                self.position[2] - listener.position[2],
            ]
        };

        let dist = length(rel);
        let ref_d = self.reference_distance.max(0.0);
        let max_d = self.max_distance.max(ref_d);
        let atten = if max_d <= ref_d || !max_d.is_finite() {
            1.0
        } else {
            let clamped = dist.clamp(ref_d, max_d);
            (1.0 - self.rolloff_factor * (clamped - ref_d) / (max_d - ref_d)).clamp(0.0, 1.0)
        };

        let total_gain = (self.gain.max(0.0)) * atten;
        if channels >= 2 || dist <= 1e-6 {
            return (total_gain, total_gain);
        }

        let right = if self.relative {
            [1.0, 0.0, 0.0]
        } else {
            listener.right
        };
        let dir = [rel[0] / dist, rel[1] / dist, rel[2] / dist];
        let pan = dot(dir, right).clamp(-1.0, 1.0);
        // Constant-power stereo pan law: pan = -1 => full left, 0 => center, +1 => full right.
        // Clamp per-channel gain to 1.0 so panned mono sources never boost above unity and clip.
        let angle = (pan + 1.0) * FRAC_PI_4;
        let left_g = (angle.cos() * std::f32::consts::SQRT_2).min(1.0);
        let right_g = (angle.sin() * std::f32::consts::SQRT_2).min(1.0);
        (total_gain * left_g, total_gain * right_g)
    }
}

struct QueuedChunk {
    samples: Samples,
    starts_pass: bool,
}

struct PlaybackState {
    state: AudioSourceState,
    channel: AudioChannel,
    spatial: SpatialParams,
    queue: VecDeque<QueuedChunk>,
    current: Option<Samples>,
    completed_chunk_seconds: f64,
    /// Fractional frame position inside `current`.
    phase: f64,
    /// Last output sample of the previous chunk for click-free cross-chunk interpolation.
    prev_frame: (f32, f32),
    /// True once the decoder has returned `Ok(None)` for the current playback.
    eof_reached: bool,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            state: AudioSourceState::Stopped,
            channel: AudioChannel::Master,
            spatial: SpatialParams::default(),
            queue: VecDeque::new(),
            current: None,
            completed_chunk_seconds: 0.0,
            phase: 0.0,
            prev_frame: (0.0, 0.0),
            eof_reached: false,
        }
    }
}

impl PlaybackState {
    fn queued_chunks(&self) -> usize {
        self.queue.len() + usize::from(self.current.is_some())
    }

    fn clear_buffers(&mut self) {
        self.queue.clear();
        self.current = None;
        self.completed_chunk_seconds = 0.0;
        self.phase = 0.0;
        self.prev_frame = (0.0, 0.0);
        self.eof_reached = false;
    }

    fn mixed_pass_position(&self) -> Option<Duration> {
        let chunk = self
            .current
            .as_ref()
            .filter(|chunk| matches!(chunk.channels, 1 | 2) && chunk.sample_rate > 0);
        let frames = chunk.map_or(0, |chunk| chunk.data.len() / chunk.channels) as f64;
        if self.state == AudioSourceState::Stopped
            || (self.eof_reached && self.queue.is_empty() && self.phase >= frames)
        {
            return None;
        }
        let chunk_seconds = chunk.map_or(0.0, |chunk| {
            self.phase.min(frames) / f64::from(chunk.sample_rate)
        });
        Some(Duration::from_secs_f64(
            self.completed_chunk_seconds + chunk_seconds,
        ))
    }

    /// Mix `frames` stereo f32 frames into `out` (length `frames * 2`),
    /// resampling from each chunk's native sample rate to `output_rate`.
    fn mix_into(
        &mut self,
        out: &mut [f32],
        output_rate: u32,
        listener: &ListenerState,
        channel_gain: f32,
    ) {
        if self.state != AudioSourceState::Playing {
            return;
        }

        let dst_rate = output_rate.max(1) as f64;
        let total_frames = out.len() / 2;
        let mut frame_idx = 0;

        while frame_idx < total_frames {
            if self.current.is_none() {
                if let Some(next) = self.queue.pop_front() {
                    if next.starts_pass {
                        self.completed_chunk_seconds = 0.0;
                    }
                    self.current = Some(next.samples);
                } else {
                    if self.eof_reached {
                        self.state = AudioSourceState::Stopped;
                    }
                    break;
                }
            }

            let chunk = self.current.as_ref().unwrap();
            let channels = chunk.channels;
            let src_frames = if channels > 0 {
                chunk.data.len() / channels
            } else {
                0
            };
            if src_frames == 0 || (channels != 1 && channels != 2) || chunk.sample_rate <= 0 {
                self.current = None;
                self.phase = 0.0;
                continue;
            }

            let step = (chunk.sample_rate as f64) / dst_rate;
            let (left_gain, right_gain) = self.spatial.channel_gains(listener, channels);
            let left_gain = left_gain * channel_gain;
            let right_gain = right_gain * channel_gain;

            while frame_idx < total_frames {
                let idx = self.phase.floor() as usize;
                if idx >= src_frames {
                    // Carry over fractional phase into the next chunk.
                    self.phase -= src_frames as f64;
                    self.completed_chunk_seconds +=
                        src_frames as f64 / f64::from(chunk.sample_rate);
                    let last = read_frame(&chunk.data, channels, src_frames - 1);
                    self.prev_frame = last;
                    self.current = None;
                    break;
                }

                let frac = (self.phase - idx as f64) as f32;
                let s0 = read_frame(&chunk.data, channels, idx);
                let s1 = if idx + 1 < src_frames {
                    read_frame(&chunk.data, channels, idx + 1)
                } else if let Some(next) = self.queue.front().map(|next| &next.samples) {
                    if next.channels == channels && next.data.len() >= channels {
                        read_frame(&next.data, channels, 0)
                    } else {
                        s0
                    }
                } else {
                    s0
                };

                let l = s0.0 + (s1.0 - s0.0) * frac;
                let r = s0.1 + (s1.1 - s0.1) * frac;

                let base = frame_idx * 2;
                out[base] += l * left_gain;
                out[base + 1] += r * right_gain;

                self.phase += step;
                frame_idx += 1;
            }
        }
    }
}

#[inline]
fn read_frame(data: &[i16], channels: usize, frame_idx: usize) -> (f32, f32) {
    if channels == 1 {
        let s = (data[frame_idx] as f32) * I16_TO_F32;
        (s, s)
    } else {
        let base = frame_idx * 2;
        (
            (data[base] as f32) * I16_TO_F32,
            (data[base + 1] as f32) * I16_TO_F32,
        )
    }
}

struct DecoderState {
    decoder: Option<Box<dyn Decoder>>,
    play_count: u32,
    plays_remaining: u32,
}

impl Default for DecoderState {
    fn default() -> Self {
        Self {
            decoder: None,
            play_count: 1,
            plays_remaining: 1,
        }
    }
}

/// Shared state for a single live audio source.
///
/// Decoding (`decoder`) and mixing (`playback`) use separate mutexes so the
/// real-time audio callback never blocks on MP3/OGG/Bink decoding.
struct SoftwareSourceInner {
    playback: Mutex<PlaybackState>,
    decoder: Mutex<DecoderState>,
}

impl SoftwareSourceInner {
    fn new() -> Self {
        Self {
            playback: Mutex::new(PlaybackState::default()),
            decoder: Mutex::new(DecoderState::default()),
        }
    }

    fn refill(&self) {
        let (playing, queued, eof) = {
            let pb = self.playback.lock().unwrap();
            (
                pb.state == AudioSourceState::Playing,
                pb.queued_chunks(),
                pb.eof_reached,
            )
        };

        if !playing {
            return;
        }

        if queued == 0 && eof {
            let mut pb = self.playback.lock().unwrap();
            if pb.queued_chunks() == 0 && pb.eof_reached {
                pb.state = AudioSourceState::Stopped;
            }
            return;
        }

        if eof || queued >= PREFILL_CHUNKS {
            return;
        }

        let needed = PREFILL_CHUNKS - queued;
        let mut decoded = Vec::with_capacity(needed);
        let mut hit_eof = false;

        {
            let Ok(mut dec_guard) = self.decoder.try_lock() else {
                return;
            };
            let dec = &mut *dec_guard;
            let Some(decoder) = dec.decoder.as_mut() else {
                return;
            };
            let plays_remaining = &mut dec.plays_remaining;
            for _ in 0..needed {
                match fetch_repeated_samples(decoder.as_mut(), plays_remaining) {
                    Ok(Some(samples)) => decoded.push(samples),
                    Ok(None) => {
                        hit_eof = true;
                        break;
                    }
                    Err(e) => {
                        log::error!("Audio: error decoding samples: {:?}", e);
                        hit_eof = true;
                        break;
                    }
                }
            }
        }

        let mut pb = self.playback.lock().unwrap();
        if pb.state != AudioSourceState::Playing {
            return;
        }
        for chunk in decoded {
            pb.queue.push_back(chunk);
        }
        if hit_eof {
            pb.eof_reached = true;
            if pb.queued_chunks() == 0 {
                pb.state = AudioSourceState::Stopped;
            }
        }
    }

    fn start_playback(&self, reset_decoder: bool, new_play_count: Option<u32>) {
        let mut decoded = Vec::with_capacity(PREFILL_CHUNKS);
        let mut hit_eof = false;
        let has_decoder;

        {
            let mut dec_guard = self.decoder.lock().unwrap();
            let dec = &mut *dec_guard;
            if let Some(count) = new_play_count {
                dec.play_count = count;
            }
            dec.plays_remaining = dec.play_count;
            has_decoder = dec.decoder.is_some();

            if let Some(decoder) = dec.decoder.as_mut() {
                if reset_decoder {
                    decoder.reset();
                }
                let plays_remaining = &mut dec.plays_remaining;
                for _ in 0..PREFILL_CHUNKS {
                    match fetch_repeated_samples(decoder.as_mut(), plays_remaining) {
                        Ok(Some(samples)) => decoded.push(samples),
                        Ok(None) => {
                            hit_eof = true;
                            break;
                        }
                        Err(e) => {
                            log::error!("Audio: error prefilling samples: {:?}", e);
                            hit_eof = true;
                            break;
                        }
                    }
                }
            }
        }

        let mut pb = self.playback.lock().unwrap();
        pb.clear_buffers();
        if !has_decoder {
            pb.state = AudioSourceState::Stopped;
            return;
        }
        for chunk in decoded {
            pb.queue.push_back(chunk);
        }
        pb.eof_reached = hit_eof;
        pb.state = AudioSourceState::Playing;
    }

    fn stop(&self) {
        let mut pb = self.playback.lock().unwrap();
        pb.state = AudioSourceState::Stopped;
        pb.clear_buffers();
    }

    fn pause(&self) {
        let mut pb = self.playback.lock().unwrap();
        if pb.state == AudioSourceState::Playing {
            pb.state = AudioSourceState::Paused;
        }
    }

    fn resume(&self) {
        let mut pb = self.playback.lock().unwrap();
        if pb.state == AudioSourceState::Paused {
            pb.state = AudioSourceState::Playing;
        }
    }

    fn state(&self) -> AudioSourceState {
        self.playback.lock().unwrap().state
    }
}

/// Pure-Rust stereo software mixer.
///
/// Decoupled from any OS audio API: desktop/mobile targets drive it from a
/// `cpal` output callback, console targets (Vita, 3DS, Switch, PlayStation)
/// can drive it from their native PCM audio thread via [`render_stereo_f32`]
/// or [`render_stereo_i16`], and tests can render buffers deterministically
/// without audio hardware.
pub struct SoftwareMixer {
    sample_rate: u32,
    master_volume_bits: AtomicU32,
    mix: Arc<AudioMix>,
    listener: Mutex<ListenerState>,
    sources: Mutex<Vec<Weak<SoftwareSourceInner>>>,
}

impl SoftwareMixer {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            master_volume_bits: AtomicU32::new(1.0f32.to_bits()),
            mix: Arc::new(AudioMix::default()),
            listener: Mutex::new(ListenerState::default()),
            sources: Mutex::new(Vec::new()),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn mix(&self) -> Arc<AudioMix> {
        self.mix.clone()
    }

    pub fn set_channel_volume(&self, channel: AudioChannel, volume: f32) -> bool {
        self.mix.set_volume(channel, volume)
    }

    pub fn channel_volume(&self, channel: AudioChannel) -> f32 {
        self.mix.volume(channel)
    }

    pub fn set_master_volume(&self, volume: f32) {
        let gain = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.master_volume_bits
            .store(gain.to_bits(), Ordering::Relaxed);
    }

    pub fn master_volume(&self) -> f32 {
        f32::from_bits(self.master_volume_bits.load(Ordering::Relaxed))
    }

    pub fn set_listener(&self, position: [f32; 3], forward: [f32; 3], up: [f32; 3]) {
        self.listener.lock().unwrap().set(position, forward, up);
    }

    fn register_source(&self) -> Arc<SoftwareSourceInner> {
        let inner = Arc::new(SoftwareSourceInner::new());
        self.sources.lock().unwrap().push(Arc::downgrade(&inner));
        inner
    }

    /// Tick all live sources (refill decoded chunk queues, drop dead handles).
    pub fn update(&self) {
        let live: Vec<Arc<SoftwareSourceInner>> = {
            let mut sources = self.sources.lock().unwrap();
            let mut live = Vec::with_capacity(sources.len());
            sources.retain(|weak| {
                if let Some(strong) = weak.upgrade() {
                    live.push(strong);
                    true
                } else {
                    false
                }
            });
            live
        };

        for src in live {
            src.refill();
        }
    }

    /// Render interleaved stereo `f32` frames into `out` (`out.len()` should
    /// be even). Safe to call from a real-time audio callback thread.
    pub fn render_stereo_f32(&self, out: &mut [f32]) {
        out.fill(0.0);
        if out.is_empty() {
            return;
        }
        let master = self.master_volume();

        let listener = self.listener.try_lock().map(|g| *g).unwrap_or_default();

        if let Ok(sources) = self.sources.try_lock() {
            for weak in sources.iter() {
                if let Some(src) = weak.upgrade() {
                    if let Ok(mut pb) = src.playback.try_lock() {
                        let channel_gain = self.mix.output_gain(pb.channel);
                        pb.mix_into(out, self.sample_rate, &listener, channel_gain);
                    }
                }
            }
        }

        // Soft-limit above 0.85 so overlapping BGM + SFX peaks never hard-clip/crackle.
        const KNEE: f32 = 0.85;
        const HEADROOM: f32 = 1.0 - KNEE;
        for sample in out.iter_mut() {
            let x = *sample * master;
            let abs = x.abs();
            *sample = if abs <= KNEE {
                x
            } else {
                x.signum() * (KNEE + HEADROOM * ((abs - KNEE) / HEADROOM).tanh())
            };
        }
    }

    /// Render interleaved stereo `i16` frames into `out` (useful for console
    /// PCM APIs such as Vita/PS `sceAudioOut`, 3DS `ndsp`, Switch `audout`).
    pub fn render_stereo_i16(&self, out: &mut [i16]) {
        let mut scratch = vec![0.0f32; out.len()];
        self.render_stereo_f32(&mut scratch);
        for (dst, &src) in out.iter_mut().zip(scratch.iter()) {
            *dst = (src * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        }
    }
}

/// Pure-Rust [`AudioEngine`] backed by [`SoftwareMixer`] and a platform PCM
/// output sink (`cpal` on desktop/mobile; headless fallback when no output
/// device is available).
pub struct SoftwareAudioEngine {
    mixer: Arc<SoftwareMixer>,
    #[cfg(not(target_os = "vita"))]
    _sink: Option<super::sink_cpal::CpalAudioSink>,
}

impl SoftwareAudioEngine {
    pub fn new() -> Self {
        #[cfg(not(target_os = "vita"))]
        {
            match Self::try_new_with_output() {
                Ok(engine) => engine,
                Err(err) => {
                    log::warn!(
                        "Audio: failed to initialize cpal output device ({}); running headless",
                        err
                    );
                    Self::new_headless(44100)
                }
            }
        }

        #[cfg(target_os = "vita")]
        {
            Self::new_headless(44100)
        }
    }

    #[cfg(not(target_os = "vita"))]
    pub fn try_new_with_output() -> anyhow::Result<Self> {
        let (mixer, sink) = super::sink_cpal::CpalAudioSink::start(|sample_rate| {
            Arc::new(SoftwareMixer::new(sample_rate))
        })
        .map_err(anyhow::Error::msg)?;
        Ok(Self {
            mixer,
            _sink: Some(sink),
        })
    }

    /// Construct a silent/headless engine with a fixed sample rate. Call
    /// [`Self::mixer`] to pull rendered PCM frames directly (for unit tests
    /// or custom console audio threads).
    pub fn new_headless(sample_rate: u32) -> Self {
        Self {
            mixer: Arc::new(SoftwareMixer::new(sample_rate)),
            #[cfg(not(target_os = "vita"))]
            _sink: None,
        }
    }

    pub fn mixer(&self) -> &Arc<SoftwareMixer> {
        &self.mixer
    }
}

impl AudioEngine for SoftwareAudioEngine {
    fn create_source(&self) -> Box<dyn AudioMemorySource> {
        Box::new(SoftwareMemorySource {
            inner: self.mixer.register_source(),
        })
    }

    fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource> {
        Box::new(SoftwareCustomDecoderSource {
            inner: self.mixer.register_source(),
        })
    }

    fn update(&self, _delta_sec: f32) {
        self.mixer.update();
        #[cfg(wgpu_web)]
        if let Some(sink) = &self._sink {
            sink.update(&self.mixer, _delta_sec);
        }
    }

    fn set_listener(&self, position: [f32; 3], forward: [f32; 3], up: [f32; 3]) {
        self.mixer.set_listener(position, forward, up);
    }

    fn set_master_volume(&self, volume: f32) {
        self.mixer.set_master_volume(volume);
    }

    fn audio_mix(&self) -> Option<Arc<AudioMix>> {
        Some(self.mixer.mix())
    }

    fn set_channel_volume(&self, channel: AudioChannel, volume: f32) -> bool {
        self.mixer.set_channel_volume(channel, volume)
    }

    fn channel_volume(&self, channel: AudioChannel) -> f32 {
        self.mixer.channel_volume(channel)
    }
}

struct SoftwareMemorySource {
    inner: Arc<SoftwareSourceInner>,
}

struct SoftwareCustomDecoderSource {
    inner: Arc<SoftwareSourceInner>,
}

macro_rules! impl_software_audio_source {
    ($ty:ty) => {
        impl AudioSource for $ty {
            fn update(&mut self) {
                self.inner.refill();
            }

            fn play(&mut self, looping: bool) {
                let count = if looping { 0 } else { 1 };
                self.inner.start_playback(false, Some(count));
            }

            fn restart(&mut self) {
                self.inner.start_playback(true, None);
            }

            fn restart_with_looping(&mut self, looping: bool) {
                self.restart_with_count(if looping { 0 } else { 1 });
            }

            fn restart_with_count(&mut self, count: u32) {
                self.inner.start_playback(true, Some(count));
            }

            fn pause(&mut self) {
                self.inner.pause();
            }

            fn resume(&mut self) {
                self.inner.resume();
            }

            fn stop(&mut self) {
                self.inner.stop();
            }

            fn state(&self) -> AudioSourceState {
                self.inner.state()
            }

            fn mixed_pass_position(&self) -> Option<Duration> {
                self.inner.playback.lock().unwrap().mixed_pass_position()
            }

            fn set_channel(&mut self, channel: AudioChannel) {
                self.inner.playback.lock().unwrap().channel = channel;
            }

            fn set_position(&mut self, position: [f32; 3]) {
                self.inner.playback.lock().unwrap().spatial.position = position;
            }

            fn set_gain(&mut self, gain: f32) {
                self.inner.playback.lock().unwrap().spatial.gain = gain;
            }

            fn set_relative(&mut self, relative: bool) {
                self.inner.playback.lock().unwrap().spatial.relative = relative;
            }

            fn set_reference_distance(&mut self, distance: f32) {
                self.inner
                    .playback
                    .lock()
                    .unwrap()
                    .spatial
                    .reference_distance = distance;
            }

            fn set_rolloff_factor(&mut self, factor: f32) {
                self.inner.playback.lock().unwrap().spatial.rolloff_factor = factor;
            }

            fn set_max_distance(&mut self, distance: f32) {
                self.inner.playback.lock().unwrap().spatial.max_distance = distance;
            }
        }
    };
}

impl_software_audio_source!(SoftwareMemorySource);
impl_software_audio_source!(SoftwareCustomDecoderSource);

impl AudioMemorySource for SoftwareMemorySource {
    fn set_data(&mut self, data: Vec<u8>, codec_hint: Codec) {
        self.inner.decoder.lock().unwrap().decoder = Some(create_decoder(data, codec_hint));
    }
}

impl AudioCustomDecoderSource for SoftwareCustomDecoderSource {
    fn set_decoder(&mut self, reader: Box<dyn Decoder>) {
        self.inner.decoder.lock().unwrap().decoder = Some(reader);
    }
}

fn fetch_repeated_samples(
    decoder: &mut dyn Decoder,
    plays_remaining: &mut u32,
) -> anyhow::Result<Option<QueuedChunk>> {
    if let Some(samples) = decoder.fetch_samples()? {
        return Ok(Some(QueuedChunk {
            samples,
            starts_pass: false,
        }));
    }
    if *plays_remaining == 1 {
        return Ok(None);
    }
    if *plays_remaining != 0 {
        *plays_remaining -= 1;
    }
    decoder.reset();
    // An empty decoder must not spin forever, even for an infinite repeat.
    Ok(decoder.fetch_samples()?.map(|samples| QueuedChunk {
        samples,
        starts_pass: true,
    }))
}

pub fn create_decoder(data: Vec<u8>, codec: Codec) -> Box<dyn Decoder> {
    match codec {
        Codec::Mp3 => Box::new(SymphoniaDecoder::new(data)),
        Codec::Ogg => Box::new(OggDecoder::new(data)),
        Codec::Wav => Box::new(WavDecoder::new(data)),
    }
}

#[inline]
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn length(v: [f32; 3]) -> f32 {
    dot(v, v).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Clip {
        position: usize,
        frames: usize,
        resets: usize,
    }

    impl Decoder for Clip {
        fn fetch_samples(&mut self) -> anyhow::Result<Option<Samples>> {
            if self.position == self.frames {
                return Ok(None);
            }
            self.position += 1;
            Ok(Some(Samples {
                data: vec![self.position as i16],
                sample_rate: 8000,
                channels: 1,
            }))
        }

        fn reset(&mut self) {
            self.position = 0;
            self.resets += 1;
        }
    }

    struct ConstantClip {
        value: i16,
        channels: usize,
        sample_rate: i32,
        frames_per_chunk: usize,
        chunks_left: usize,
        total_chunks: usize,
    }

    impl Decoder for ConstantClip {
        fn fetch_samples(&mut self) -> anyhow::Result<Option<Samples>> {
            if self.chunks_left == 0 {
                return Ok(None);
            }
            self.chunks_left -= 1;
            Ok(Some(Samples {
                data: vec![self.value; self.frames_per_chunk * self.channels],
                sample_rate: self.sample_rate,
                channels: self.channels,
            }))
        }

        fn reset(&mut self) {
            self.chunks_left = self.total_chunks;
        }
    }

    #[test]
    fn finite_repetitions_preserve_all_frames_and_then_exhaust() {
        let mut clip = Clip {
            position: 0,
            frames: 2,
            resets: 0,
        };
        let mut remaining = 3;
        let mut frames = vec![];
        while let Some(frame) = fetch_repeated_samples(&mut clip, &mut remaining).unwrap() {
            frames.extend(frame.samples.data);
        }
        assert_eq!(frames, [1, 2, 1, 2, 1, 2]);
        assert_eq!(clip.resets, 2);
        assert!(
            fetch_repeated_samples(&mut clip, &mut remaining)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn infinite_repetitions_keep_refilling_but_empty_decoders_do_not_spin() {
        let mut clip = Clip {
            position: 0,
            frames: 2,
            resets: 0,
        };
        let mut remaining = 0;
        for expected in [1, 2, 1, 2, 1, 2] {
            assert_eq!(
                fetch_repeated_samples(&mut clip, &mut remaining)
                    .unwrap()
                    .unwrap()
                    .samples
                    .data,
                [expected],
            );
        }
        assert_eq!(remaining, 0);
        clip.frames = 0;
        clip.position = 0;
        assert!(
            fetch_repeated_samples(&mut clip, &mut remaining)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn mixed_pass_position_tracks_consumption_not_decoder_rewind() {
        let engine = SoftwareAudioEngine::new_headless(8000);
        let mut source = engine.create_custom_decoder_source();
        source.set_decoder(Box::new(ConstantClip {
            value: 1000,
            channels: 1,
            sample_rate: 4000,
            frames_per_chunk: 4,
            chunks_left: 2,
            total_chunks: 2,
        }));
        let render = |frames: usize| engine.mixer().render_stereo_f32(&mut vec![0.; frames * 2]);
        source.play(true); // Prefill already contains several passes.
        assert_eq!(source.mixed_pass_position(), Some(Duration::ZERO));
        render(12);
        assert_eq!(
            source.mixed_pass_position(),
            Some(Duration::from_micros(1500))
        );
        source.pause();
        render(16);
        assert_eq!(
            source.mixed_pass_position(),
            Some(Duration::from_micros(1500))
        );
        source.resume();
        render(4);
        assert_eq!(source.mixed_pass_position(), Some(Duration::from_millis(2)));
        render(2);
        assert_eq!(
            source.mixed_pass_position(),
            Some(Duration::from_micros(250))
        );
        source.restart();
        assert_eq!(source.mixed_pass_position(), Some(Duration::ZERO));
    }

    #[test]
    fn engine_owned_source_counts_repeats_and_stops_when_drained() {
        struct CountedClip {
            end: bool,
            frames: Arc<AtomicUsize>,
        }

        impl Decoder for CountedClip {
            fn fetch_samples(&mut self) -> anyhow::Result<Option<Samples>> {
                if self.end {
                    return Ok(None);
                }
                self.end = true;
                self.frames.fetch_add(1, Ordering::SeqCst);
                Ok(Some(Samples {
                    data: vec![0; 400],
                    sample_rate: 8000,
                    channels: 1,
                }))
            }

            fn reset(&mut self) {
                self.end = false;
            }
        }

        let engine = SoftwareAudioEngine::new_headless(8000);
        let frames = Arc::new(AtomicUsize::new(0));
        let mut source = engine.create_custom_decoder_source();
        source.set_decoder(Box::new(CountedClip {
            end: false,
            frames: frames.clone(),
        }));
        source.restart_with_count(3);
        assert_eq!(frames.load(Ordering::SeqCst), 3);

        // Drain all 3 * 400 frames plus one extra frame to hit EOF.
        let mut out = vec![0.0f32; 1300 * 2];
        engine.mixer().render_stereo_f32(&mut out);
        engine.update(0.0);
        assert_eq!(source.state(), AudioSourceState::Stopped);

        source.restart_with_count(0);
        assert_eq!(frames.load(Ordering::SeqCst), 23);
        source.pause();
        engine.update(0.0);
        assert_eq!(source.state(), AudioSourceState::Paused);
        assert_eq!(frames.load(Ordering::SeqCst), 23);
        source.resume();
        source.restart_with_count(2);
        assert_eq!(frames.load(Ordering::SeqCst), 25);
        source.stop();
        assert_eq!(source.state(), AudioSourceState::Stopped);
    }

    #[test]
    fn linear_clamped_distance_attenuation_and_stereo_panning() {
        let engine = SoftwareAudioEngine::new_headless(44100);
        engine.set_listener([0.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);

        let mut source = engine.create_custom_decoder_source();
        source.set_decoder(Box::new(ConstantClip {
            value: 16384, // 0.5
            channels: 1,
            sample_rate: 44100,
            frames_per_chunk: 64,
            chunks_left: 4,
            total_chunks: 4,
        }));
        source.set_reference_distance(10.0);
        source.set_max_distance(20.0);
        source.set_rolloff_factor(1.0);
        // Halfway between ref (10) and max (20) directly to the right (+X).
        source.set_position([15.0, 0.0, 0.0]);
        source.play(false);

        let mut out = vec![0.0f32; 8 * 2];
        engine.mixer().render_stereo_f32(&mut out);
        // Full right pan => left ~ 0, right = 0.5 * 0.5 = 0.25 (atten = 0.5, pan capped at unity).
        assert!(out[0].abs() < 1e-4, "expected silent left, got {}", out[0]);
        assert!((out[1] - 0.25).abs() < 1e-3, "unexpected right {}", out[1]);

        // Beyond max_distance => silent.
        source.set_position([25.0, 0.0, 0.0]);
        engine.mixer().render_stereo_f32(&mut out);
        assert!(out.iter().all(|&s| s.abs() < 1e-6));
    }

    #[test]
    fn resampling_and_master_volume_scale_output() {
        let engine = SoftwareAudioEngine::new_headless(48000);
        engine.set_master_volume(0.5);

        let mut source = engine.create_custom_decoder_source();
        source.set_decoder(Box::new(ConstantClip {
            value: 16384, // 0.5
            channels: 2,
            sample_rate: 24000, // 2x upsample to 48000
            frames_per_chunk: 16,
            chunks_left: 2,
            total_chunks: 2,
        }));
        source.set_relative(true);
        source.play(false);

        // 32 source frames at 24 kHz => 64 output frames at 48 kHz.
        let mut out = vec![0.0f32; 64 * 2];
        engine.mixer().render_stereo_f32(&mut out);
        assert!((out[0] - 0.25).abs() < 1e-3, "got {}", out[0]);
        assert!((out[127] - 0.25).abs() < 1e-3, "got {}", out[127]);
    }

    #[test]
    fn channel_volumes_scale_music_and_sound_independently_on_audio_thread() {
        let engine = SoftwareAudioEngine::new_headless(48000);
        engine.set_master_volume(1.0);
        assert!(engine.set_channel_volume(AudioChannel::Music, 0.25));
        assert!(engine.set_channel_volume(AudioChannel::Sound, 0.5));

        let mut music = engine.create_custom_decoder_source();
        music.set_channel(AudioChannel::Music);
        music.set_decoder(Box::new(ConstantClip {
            value: 16384, // 0.5
            channels: 2,
            sample_rate: 48000,
            frames_per_chunk: 32,
            chunks_left: 4,
            total_chunks: 4,
        }));
        music.set_relative(true);
        music.play(false);

        let mut sound = engine.create_custom_decoder_source();
        sound.set_channel(AudioChannel::Sound);
        sound.set_decoder(Box::new(ConstantClip {
            value: 16384, // 0.5
            channels: 2,
            sample_rate: 48000,
            frames_per_chunk: 32,
            chunks_left: 4,
            total_chunks: 4,
        }));
        sound.set_relative(true);
        sound.play(false);

        // First render: 0.5 * 0.25 + 0.5 * 0.5 = 0.375
        let mut out = vec![0.0f32; 16 * 2];
        engine.mixer().render_stereo_f32(&mut out);
        assert!((out[0] - 0.375).abs() < 1e-3, "got {}", out[0]);

        let mix = engine.audio_mix().unwrap();
        mix.set_music_muted(true);
        mix.set_music_muted(true);
        engine.mixer().render_stereo_f32(&mut out);
        assert!((out[0] - 0.25).abs() < 1e-3, "got {}", out[0]);
        assert_eq!(engine.channel_volume(AudioChannel::Music), 0.25);

        mix.set_music_muted(false);
        engine.mixer().render_stereo_f32(&mut out);
        assert!((out[0] - 0.375).abs() < 1e-3, "got {}", out[0]);
    }
}
