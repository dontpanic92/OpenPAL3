use super::mixer::SoftwareMixer;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use std::sync::Arc;

/// Thin `cpal` output stream that pulls stereo PCM from [`SoftwareMixer`].
pub struct CpalAudioSink {
    _stream: Stream,
}

impl CpalAudioSink {
    pub fn start<F>(make_mixer: F) -> Result<(Arc<SoftwareMixer>, Self), String>
    where
        F: FnOnce(u32) -> Arc<SoftwareMixer>,
    {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "no default audio output device".to_string())?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("default_output_config failed: {}", e))?;

        let sample_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();

        let mixer = make_mixer(sample_rate);
        let err_fn = |err| log::error!("Audio output stream error: {}", err);

        let stream = match sample_format {
            SampleFormat::F32 => {
                build_f32_stream(&device, &config, channels, mixer.clone(), err_fn)
            }
            SampleFormat::I16 => {
                build_i16_stream(&device, &config, channels, mixer.clone(), err_fn)
            }
            SampleFormat::U16 => {
                build_u16_stream(&device, &config, channels, mixer.clone(), err_fn)
            }
            other => {
                return Err(format!("unsupported cpal sample format: {:?}", other));
            }
        }
        .map_err(|e| format!("build_output_stream failed: {}", e))?;

        stream
            .play()
            .map_err(|e| format!("audio stream play failed: {}", e))?;

        Ok((mixer, Self { _stream: stream }))
    }
}

fn build_f32_stream<E>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: usize,
    mixer: Arc<SoftwareMixer>,
    err_fn: E,
) -> Result<Stream, cpal::BuildStreamError>
where
    E: FnMut(cpal::StreamError) + Send + 'static,
{
    let mut scratch = Vec::new();
    device.build_output_stream(
        config,
        move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
            if channels == 2 {
                mixer.render_stereo_f32(data);
            } else {
                let frames = data.len() / channels.max(1);
                scratch.resize(frames * 2, 0.0);
                mixer.render_stereo_f32(&mut scratch);
                write_channels(data, &scratch, channels, |s| s);
            }
        },
        err_fn,
        None,
    )
}

fn build_i16_stream<E>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: usize,
    mixer: Arc<SoftwareMixer>,
    err_fn: E,
) -> Result<Stream, cpal::BuildStreamError>
where
    E: FnMut(cpal::StreamError) + Send + 'static,
{
    let mut scratch = Vec::new();
    device.build_output_stream(
        config,
        move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
            let frames = data.len() / channels.max(1);
            scratch.resize(frames * 2, 0.0);
            mixer.render_stereo_f32(&mut scratch);
            write_channels(data, &scratch, channels, |s| {
                (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16
            });
        },
        err_fn,
        None,
    )
}

fn build_u16_stream<E>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: usize,
    mixer: Arc<SoftwareMixer>,
    err_fn: E,
) -> Result<Stream, cpal::BuildStreamError>
where
    E: FnMut(cpal::StreamError) + Send + 'static,
{
    let mut scratch = Vec::new();
    device.build_output_stream(
        config,
        move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
            let frames = data.len() / channels.max(1);
            scratch.resize(frames * 2, 0.0);
            mixer.render_stereo_f32(&mut scratch);
            write_channels(data, &scratch, channels, |s| {
                ((s * 0.5 + 0.5) * 65535.0).round().clamp(0.0, 65535.0) as u16
            });
        },
        err_fn,
        None,
    )
}

#[inline]
fn write_channels<T: Copy>(out: &mut [T], stereo: &[f32], channels: usize, convert: fn(f32) -> T) {
    match channels {
        0 => {}
        1 => {
            for (dst, pair) in out.iter_mut().zip(stereo.chunks_exact(2)) {
                *dst = convert((pair[0] + pair[1]) * 0.5);
            }
        }
        2 => {
            for (dst, &s) in out.iter_mut().zip(stereo.iter()) {
                *dst = convert(s);
            }
        }
        n => {
            let zero = convert(0.0);
            for (frame, pair) in out.chunks_exact_mut(n).zip(stereo.chunks_exact(2)) {
                frame[0] = convert(pair[0]);
                frame[1] = convert(pair[1]);
                for extra in &mut frame[2..] {
                    *extra = zero;
                }
            }
        }
    }
}
