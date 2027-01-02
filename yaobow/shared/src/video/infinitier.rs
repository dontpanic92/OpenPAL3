use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use radiance::platform_time::Instant;

use infinitier_bik_decoder::{
    AudioDecoder, AudioTrack, BikHeader, VideoDecoder, VideoFrame, parse_header,
};
use log::{error, warn};
use radiance::audio::{AudioCustomDecoderSource, AudioEngine, AudioSourceState, Decoder, Samples};
use radiance::rendering::{ComponentFactory, Texture};
use radiance::ui::VideoFrameHandle;
use radiance::utils::SeekRead;
use radiance::video::{VideoStream, VideoStreamState, upload_frame_texture};

pub struct VideoStreamBink {
    reader: Option<Box<dyn SeekRead>>,
    factory: Option<Rc<dyn ComponentFactory>>,
    audio_engine: Rc<dyn AudioEngine>,
    playback: Option<BinkPlayback>,
    state: VideoStreamState,
    looping: bool,
    clock: PlaybackClock,
    current_texture: Option<Box<dyn Texture>>,
}

struct BinkPlayback {
    reader: Box<dyn SeekRead>,
    header: BikHeader,
    video: VideoDecoder,
    audio: Option<BinkAudioState>,
    audio_queue: Arc<Mutex<VecDeque<Samples>>>,
    audio_source: Option<Box<dyn AudioCustomDecoderSource>>,
    frame_idx: usize,
    current_frame: Option<RgbaFrame>,
    packet: Vec<u8>,
}

struct BinkAudioState {
    decoder: AudioDecoder,
    track: AudioTrack,
}

struct RgbaFrame {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

struct PlaybackClock {
    started_at: Instant,
    paused_at: Option<Instant>,
    duration_us: u64,
}

impl PlaybackClock {
    fn new(duration_us: u64) -> Self {
        Self {
            started_at: Instant::now(),
            paused_at: None,
            duration_us,
        }
    }

    fn position_us(&self) -> u64 {
        let now = self.paused_at.unwrap_or_else(Instant::now);
        now.saturating_duration_since(self.started_at)
            .as_micros()
            .min(u128::from(u64::MAX)) as u64
    }

    fn position_in_loop_us(&self) -> u64 {
        if self.duration_us == 0 {
            0
        } else {
            self.position_us() % self.duration_us
        }
    }

    fn seek(&mut self, position_us: u64) {
        let now = Instant::now();
        self.started_at = now
            .checked_sub(Duration::from_micros(position_us))
            .unwrap_or(now);
        if self.paused_at.is_some() {
            self.paused_at = Some(now);
        }
    }

    fn pause(&mut self) {
        self.paused_at.get_or_insert_with(Instant::now);
    }

    fn resume(&mut self) {
        if let Some(paused_at) = self.paused_at.take() {
            self.started_at += paused_at.elapsed();
        }
    }
}

impl VideoStreamBink {
    pub fn create(
        factory: Rc<dyn ComponentFactory>,
        audio_engine: Rc<dyn AudioEngine>,
    ) -> Box<dyn VideoStream> {
        Box::new(Self::new(Some(factory), audio_engine))
    }

    fn new(factory: Option<Rc<dyn ComponentFactory>>, audio_engine: Rc<dyn AudioEngine>) -> Self {
        Self {
            reader: None,
            factory,
            audio_engine,
            playback: None,
            state: VideoStreamState::Stopped,
            looping: false,
            clock: PlaybackClock::new(0),
            current_texture: None,
        }
    }

    pub fn open_rgba(
        reader: Box<dyn SeekRead>,
        audio_engine: Rc<dyn AudioEngine>,
    ) -> anyhow::Result<Self> {
        let mut stream = Self::new(None, audio_engine);
        stream.initialize(reader, false)?;
        Ok(stream)
    }

    fn initialize(
        &mut self,
        reader: Box<dyn SeekRead>,
        playing: bool,
    ) -> anyhow::Result<(u32, u32)> {
        let mut playback = BinkPlayback::new(reader)?;
        let mut source = self.audio_engine.create_custom_decoder_source();
        if self.factory.is_none() {
            source.set_relative(true);
        }
        playback.set_audio_source(source);
        playback.decode_next()?;
        let frame = playback
            .current_frame
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("The Bink video contains no frames."))?;
        let size = (frame.width, frame.height);
        self.clock = PlaybackClock::new(playback.duration_us());
        self.clock.seek(0);
        if playing && let Some(source) = playback.audio_source.as_mut() {
            source.play(self.looping);
        }
        self.state = if playing {
            VideoStreamState::Playing
        } else {
            VideoStreamState::Paused
        };
        if !playing {
            self.clock.pause();
        }
        self.playback = Some(playback);
        Ok(size)
    }

    pub fn rgba_frame(&mut self) -> anyhow::Result<(usize, u32, u32, &[u8])> {
        self.update_frame()?;
        self.audio_engine.update(0.);
        let playback = self
            .playback
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No active video."))?;
        let frame = playback
            .current_frame
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No decoded video frame."))?;
        Ok((playback.frame_idx, frame.width, frame.height, &frame.pixels))
    }

    pub fn restart_rgba(&mut self) -> anyhow::Result<()> {
        self.stop();
        let playback = self
            .playback
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("No active video."))?;
        playback.seek_frame(0)?;
        if let Some(source) = playback.audio_source.as_mut() {
            source.play(false);
        }
        self.clock = PlaybackClock::new(playback.duration_us());
        self.state = VideoStreamState::Playing;
        Ok(())
    }

    fn update_frame(&mut self) -> anyhow::Result<()> {
        if self.state != VideoStreamState::Playing {
            return Ok(());
        }
        let Some(playback) = self.playback.as_mut() else {
            return Ok(());
        };
        let frame_duration_us = playback.frame_duration_us();
        let position_us = self.clock.position_us();
        let target_frame = (position_us / frame_duration_us as u64) as usize;
        let frame_count = playback.header.frames.len();

        if target_frame >= frame_count && !self.looping {
            self.state = VideoStreamState::Stopped;
            if let Some(source) = playback.audio_source.as_mut() {
                source.stop();
            }
            return Ok(());
        }
        let target_frame = if self.looping {
            target_frame % frame_count
        } else {
            target_frame
        };
        if self.looping && target_frame < playback.frame_idx.saturating_sub(1) {
            if let Err(error) = playback.seek_frame(0) {
                self.stop();
                return Err(error.into());
            }
            self.clock.seek(0);
        }

        let playback = self.playback.as_mut().unwrap();
        while playback.frame_idx <= target_frame {
            if let Err(error) = playback.decode_next() {
                self.stop();
                return Err(error.into());
            }
        }
        Ok(())
    }
}

impl VideoStream for VideoStreamBink {
    fn set_reader(&mut self, reader: Box<dyn SeekRead>) {
        self.reader = Some(reader);
    }

    fn play(&mut self, looping: bool) -> (u32, u32) {
        self.looping = looping;
        let Some(reader) = self.reader.take() else {
            return (0, 0);
        };
        match self.initialize(reader, true) {
            Ok(size) => size,
            Err(error) => {
                self.stop();
                error!("failed to start Bink video: {error:#}");
                (0, 0)
            }
        }
    }

    fn stop(&mut self) {
        self.state = VideoStreamState::Stopped;
        self.clock.pause();
        if let Some(playback) = self.playback.as_mut() {
            if let Some(source) = playback.audio_source.as_mut() {
                source.stop();
            }
        }
    }

    fn pause(&mut self) {
        if self.state == VideoStreamState::Playing {
            self.state = VideoStreamState::Paused;
            self.clock.pause();
            if let Some(playback) = self.playback.as_mut() {
                if let Some(source) = playback.audio_source.as_mut() {
                    source.pause();
                }
            }
        }
    }

    fn resume(&mut self) {
        if self.state == VideoStreamState::Paused {
            self.state = VideoStreamState::Playing;
            self.clock.resume();
            if let Some(playback) = self.playback.as_mut() {
                if let Some(source) = playback.audio_source.as_mut() {
                    if self.factory.is_none() && source.state() == AudioSourceState::Stopped {
                        source.play(self.looping);
                    } else {
                        source.resume();
                    }
                }
            }
        }
    }

    fn get_texture(&mut self, previous: Option<VideoFrameHandle>) -> Option<VideoFrameHandle> {
        if let Err(error) = self.update_frame() {
            error!("failed to decode Bink video: {error:#}");
        }
        let factory = self.factory.as_ref()?;
        let frame = self.playback.as_ref()?.current_frame.as_ref()?;
        let (texture, handle) = upload_frame_texture(
            factory.as_ref(),
            &frame.pixels,
            frame.width,
            frame.width,
            frame.height,
            previous,
        );
        self.current_texture = Some(texture);
        Some(handle)
    }

    fn get_state(&self) -> VideoStreamState {
        self.state
    }

    fn has_unfinished_frame(&self) -> bool {
        self.state != VideoStreamState::Stopped
            && self
                .playback
                .as_ref()
                .is_some_and(|playback| playback.frame_idx.max(1) < playback.header.frames.len())
    }

    fn duration_ms(&self) -> i64 {
        self.playback
            .as_ref()
            .map(|playback| (playback.duration_us() / 1000) as i64)
            .unwrap_or(0)
    }

    fn position_ms(&self) -> i64 {
        if self.looping {
            (self.clock.position_in_loop_us() / 1000) as i64
        } else {
            (self.clock.position_us().min(self.clock.duration_us) / 1000) as i64
        }
    }

    fn seek_ms(&mut self, ms: i64) {
        let Some(playback) = self.playback.as_mut() else {
            return;
        };
        let position_ms = ms.max(0).min((playback.duration_us() / 1000) as i64) as u64;
        let target_frame = (position_ms * 1000 / playback.frame_duration_us() as u64) as usize;
        let target_frame = target_frame.min(playback.header.frames.len().saturating_sub(1));
        if let Some(source) = playback.audio_source.as_mut() {
            source.restart_with_looping(self.looping);
            if self.state != VideoStreamState::Playing {
                source.pause();
            }
        }
        if let Err(error) = playback.seek_frame(target_frame) {
            warn!("failed to seek Bink video to {position_ms} ms: {error}");
            return;
        }
        self.clock.seek(position_ms * 1000);
    }

    fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    fn looping(&self) -> bool {
        self.looping
    }

    fn restart(&mut self) {
        self.seek_ms(0);
        if self.state == VideoStreamState::Stopped {
            self.state = VideoStreamState::Playing;
            self.clock.resume();
            if let Some(source) = self
                .playback
                .as_mut()
                .and_then(|playback| playback.audio_source.as_mut())
            {
                source.resume();
            }
        }
    }
}

impl BinkPlayback {
    fn new(mut reader: Box<dyn SeekRead>) -> Result<Self, infinitier_bik_decoder::BikError> {
        let header = parse_header(&mut reader)?;
        let video = VideoDecoder::new(&header)?;
        let audio = match header.audio_tracks.first() {
            Some(track) => Some(BinkAudioState {
                decoder: AudioDecoder::new(track)?,
                track: *track,
            }),
            None => None,
        };
        Ok(Self {
            reader,
            header,
            video,
            audio,
            audio_queue: Arc::new(Mutex::new(VecDeque::new())),
            audio_source: None,
            frame_idx: 0,
            current_frame: None,
            packet: Vec::new(),
        })
    }

    fn set_audio_source(&mut self, mut source: Box<dyn AudioCustomDecoderSource>) {
        if self.audio.is_none() {
            return;
        }
        source.set_decoder(Box::new(BinkAudioQueue {
            queue: self.audio_queue.clone(),
            channels: self
                .audio
                .as_ref()
                .map(|audio| audio.track.flags.channels() as usize)
                .unwrap_or(2),
            sample_rate: self
                .audio
                .as_ref()
                .map(|audio| audio.track.sample_rate as i32)
                .unwrap_or(44100),
        }));
        self.audio_source = Some(source);
    }

    fn frame_duration_us(&self) -> u32 {
        (self.header.fps_den as u64 * 1_000_000 / self.header.fps_num.max(1) as u64).max(1) as u32
    }

    fn duration_us(&self) -> u64 {
        self.header.frame_count as u64 * self.frame_duration_us() as u64
    }

    fn decode_next(&mut self) -> Result<(), infinitier_bik_decoder::BikError> {
        self.decode_next_with_audio(true)
    }

    fn decode_next_with_audio(
        &mut self,
        enqueue_audio: bool,
    ) -> Result<(), infinitier_bik_decoder::BikError> {
        let Some(entry) = self.header.frames.get(self.frame_idx).copied() else {
            return Ok(());
        };
        self.packet.resize(entry.size as usize, 0);
        self.reader.seek(SeekFrom::Start(entry.pos as u64))?;
        self.reader.read_exact(&mut self.packet)?;

        let video_bytes = if let Some(audio) = self.audio.as_mut() {
            if self.packet.len() < 4 {
                return Err(infinitier_bik_decoder::BikError::Malformed(
                    "Bink frame is missing audio length",
                ));
            }
            let audio_len = u32::from_le_bytes(self.packet[..4].try_into().unwrap()) as usize;
            let audio_end = 4usize.saturating_add(audio_len);
            if audio_end > self.packet.len() {
                return Err(infinitier_bik_decoder::BikError::Malformed(
                    "Bink audio packet extends beyond frame",
                ));
            }
            let samples = audio.decoder.decode_packet(&self.packet[4..audio_end])?;
            if enqueue_audio && !samples.is_empty() {
                self.audio_queue.lock().unwrap().push_back(Samples {
                    data: samples,
                    channels: audio.track.flags.channels() as usize,
                    sample_rate: audio.track.sample_rate as i32,
                });
            }
            &self.packet[audio_end..]
        } else {
            &self.packet
        };
        let decoded = self.video.decode_frame(video_bytes)?;
        self.current_frame = Some(rgba_frame(decoded));
        self.frame_idx += 1;
        Ok(())
    }

    fn seek_frame(&mut self, target_frame: usize) -> Result<(), infinitier_bik_decoder::BikError> {
        let start = (0..=target_frame)
            .rev()
            .find(|index| self.header.frames[*index].keyframe)
            .unwrap_or(0);
        self.video = VideoDecoder::new(&self.header)?;
        if let Some(track) = self.header.audio_tracks.first() {
            self.audio = Some(BinkAudioState {
                decoder: AudioDecoder::new(track)?,
                track: *track,
            });
        }
        self.audio_queue.lock().unwrap().clear();
        self.frame_idx = start;
        while self.frame_idx <= target_frame {
            self.decode_next_with_audio(self.frame_idx == target_frame)?;
        }
        Ok(())
    }
}

struct BinkAudioQueue {
    queue: Arc<Mutex<VecDeque<Samples>>>,
    channels: usize,
    sample_rate: i32,
}

impl Decoder for BinkAudioQueue {
    fn fetch_samples(&mut self) -> anyhow::Result<Option<Samples>> {
        Ok(self.queue.lock().unwrap().pop_front().or_else(|| {
            Some(Samples {
                data: vec![0; 100 * self.channels],
                channels: self.channels,
                sample_rate: self.sample_rate,
            })
        }))
    }

    fn reset(&mut self) {
        self.queue.lock().unwrap().clear();
    }
}

fn rgba_frame(frame: &VideoFrame) -> RgbaFrame {
    let width = frame.y.width as usize;
    let height = frame.y.height as usize;
    let mut pixels = vec![0; width * height * 4];
    for y in 0..height {
        let y_row = &frame.y.data[y * frame.y.stride..y * frame.y.stride + width];
        let chroma_width = frame.u.width as usize;
        let u_row =
            &frame.u.data[(y / 2) * frame.u.stride..(y / 2) * frame.u.stride + chroma_width];
        let v_row =
            &frame.v.data[(y / 2) * frame.v.stride..(y / 2) * frame.v.stride + chroma_width];
        for x in 0..width {
            let luma = i32::from(y_row[x]);
            let chroma_u = i32::from(u_row[x / 2]) - 128;
            let chroma_v = i32::from(v_row[x / 2]) - 128;
            let red = (luma + (359 * chroma_v >> 8)).clamp(0, 255) as u8;
            let green = (luma - (88 * chroma_u + 183 * chroma_v >> 8)).clamp(0, 255) as u8;
            let blue = (luma + (454 * chroma_u >> 8)).clamp(0, 255) as u8;
            let offset = (y * width + x) * 4;
            pixels[offset] = red;
            pixels[offset + 1] = green;
            pixels[offset + 2] = blue;
            pixels[offset + 3] = frame
                .alpha
                .as_ref()
                .map(|alpha| alpha.data[y * alpha.stride + x])
                .unwrap_or(255);
        }
    }
    RgbaFrame {
        width: frame.y.width,
        height: frame.y.height,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use infinitier_bik_decoder::AudioFlags;

    use super::BinkPlayback;

    #[test]
    #[ignore = "requires a local commercial BIK file"]
    fn decodes_local_dct_and_rdft_movies() {
        decode_movie(std::env::var("YAOBOW_BIK_DCT").ok(), true);
        decode_movie(std::env::var("YAOBOW_BIK_RDFT_PAL4").ok(), false);
        decode_movie(std::env::var("YAOBOW_BIK_RDFT_SWD").ok(), false);
    }

    fn decode_movie(path: Option<String>, expected_dct: bool) {
        let Some(path) = path else {
            return;
        };
        let file = File::open(&path).unwrap_or_else(|error| panic!("open {path}: {error}"));
        let mut playback = BinkPlayback::new(Box::new(file))
            .unwrap_or_else(|error| panic!("parse {path}: {error}"));
        let track = playback
            .header
            .audio_tracks
            .first()
            .expect("prototype fixture should contain audio");
        assert_eq!(track.flags.contains(AudioFlags::USE_DCT), expected_dct);

        for frame in 0..10.min(playback.header.frame_count as usize) {
            playback
                .decode_next()
                .unwrap_or_else(|error| panic!("decode {path} frame {frame}: {error}"));
            let decoded = playback.current_frame.as_ref().unwrap();
            assert_eq!(
                decoded.pixels.len(),
                decoded.width as usize * decoded.height as usize * 4
            );
        }
        assert!(playback.audio_queue.lock().unwrap().iter().any(|chunk| {
            !chunk.data.is_empty() && chunk.channels > 0 && chunk.sample_rate > 0
        }));
        let target = 5.min(playback.header.frame_count.saturating_sub(1) as usize);
        playback
            .seek_frame(target)
            .unwrap_or_else(|error| panic!("seek {path} to frame {target}: {error}"));
        assert!(playback.current_frame.is_some());
        assert_eq!(playback.frame_idx, target + 1);
        assert!(playback.audio_queue.lock().unwrap().len() <= 1);
    }
}
