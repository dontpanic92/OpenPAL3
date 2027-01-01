//! HarmonyOS audio output sink backed by the native OHAudio (OH_AudioRenderer) API.
//!
//! Every OHAudio symbol is resolved at runtime via `dlopen`/`dlsym` so that
//! differences in system library versions never cause `dlopen("libyaobow_lib.so")`
//! to fail with `Error relocating ... symbol not found`. The renderer is created
//! once and kept alive for the process lifetime; recreating an OHAudio renderer
//! in quick succession is known to crash `AudioPolicyManager` on HarmonyOS.
//! Its write callback pulls stereo f32 PCM from [`SoftwareMixer`], converts to
//! interleaved S16LE, and returns the number of bytes written.

use crate::audio::SoftwareMixer;
use std::ffi::{c_char, c_void};
use std::sync::{Arc, Mutex};

const SAMPLE_RATE: i32 = 48000;
const CHANNEL_COUNT: i32 = 2;
const AUDIOSTREAM_TYPE_RENDERER: i32 = 1;
const AUDIOSTREAM_SAMPLE_S16LE: i32 = 1;
const AUDIOSTREAM_USAGE_GAME: i32 = 11;
const AUDIOSTREAM_LATENCY_MODE_FAST: i32 = 1;
const AUDIOSTREAM_SUCCESS: i32 = 0;
const RTLD_NOW: i32 = 2;

#[repr(C)]
struct OhosRendererCallbacks {
    on_write_data: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, i32) -> i32>,
    on_stream_event: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> i32>,
    on_interrupt_event: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, i32, i32) -> i32>,
    on_error: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> i32>,
}

type CreateBuilderFn = unsafe extern "C" fn(*mut *mut c_void, i32) -> i32;
type SetIntFn = unsafe extern "C" fn(*mut c_void, i32) -> i32;
type SetCallbackFn = unsafe extern "C" fn(*mut c_void, OhosRendererCallbacks, *mut c_void) -> i32;
type GenerateRendererFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
type ReleaseBuilderFn = unsafe extern "C" fn(*mut c_void) -> i32;
type StartRendererFn = unsafe extern "C" fn(*mut c_void) -> i32;

struct OhosAudioApi {
    create_builder: CreateBuilderFn,
    set_sampling_rate: SetIntFn,
    set_channel_count: SetIntFn,
    set_sample_format: SetIntFn,
    set_latency_mode: Option<SetIntFn>,
    set_usage: Option<SetIntFn>,
    set_renderer_callback: SetCallbackFn,
    generate_renderer: GenerateRendererFn,
    release_builder: Option<ReleaseBuilderFn>,
    start_renderer: StartRendererFn,
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

unsafe fn resolve<T>(handle: *mut c_void, name: &[u8]) -> Option<T> {
    let ptr = unsafe { dlsym(handle, name.as_ptr() as *const c_char) };
    if ptr.is_null() {
        log::warn!(
            "OHOS OHAudio missing symbol: {}",
            String::from_utf8_lossy(&name[..name.len() - 1])
        );
        None
    } else {
        Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
    }
}

unsafe fn load_api() -> Result<OhosAudioApi, String> {
    let handle = dlopen(b"libohaudio.so\0".as_ptr() as *const c_char, RTLD_NOW);
    if handle.is_null() {
        let err = dlerror();
        let msg = if err.is_null() {
            "unknown error".to_string()
        } else {
            std::ffi::CStr::from_ptr(err).to_string_lossy().into_owned()
        };
        return Err(format!("dlopen(libohaudio.so) failed: {msg}"));
    }
    Ok(OhosAudioApi {
        create_builder: resolve(handle, b"OH_AudioStreamBuilder_Create\0")
            .ok_or("missing Create")?,
        set_sampling_rate: resolve(handle, b"OH_AudioStreamBuilder_SetSamplingRate\0")
            .ok_or("missing SetSamplingRate")?,
        set_channel_count: resolve(handle, b"OH_AudioStreamBuilder_SetChannelCount\0")
            .ok_or("missing SetChannelCount")?,
        set_sample_format: resolve(handle, b"OH_AudioStreamBuilder_SetSampleFormat\0")
            .ok_or("missing SetSampleFormat")?,
        set_latency_mode: resolve(handle, b"OH_AudioStreamBuilder_SetLatencyMode\0"),
        set_usage: resolve(handle, b"OH_AudioStreamBuilder_SetUsage\0"),
        set_renderer_callback: resolve(handle, b"OH_AudioStreamBuilder_SetRendererCallback\0")
            .ok_or("missing SetRendererCallback")?,
        generate_renderer: resolve(handle, b"OH_AudioStreamBuilder_GenerateRenderer\0")
            .ok_or("missing GenerateRenderer")?,
        release_builder: resolve(handle, b"OH_AudioStreamBuilder_Release\0"),
        start_renderer: resolve(handle, b"OH_AudioRenderer_Start\0").ok_or("missing Start")?,
    })
}

static ACTIVE_MIXER: Mutex<Option<Arc<SoftwareMixer>>> = Mutex::new(None);
static CALLBACK_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

unsafe extern "C" fn on_write_data(
    _renderer: *mut c_void,
    _user_data: *mut c_void,
    buffer: *mut c_void,
    length: i32,
) -> i32 {
    if buffer.is_null() || length <= 0 {
        return 0;
    }
    let Some(mixer) = ACTIVE_MIXER.lock().ok().and_then(|g| g.clone()) else {
        return 0;
    };
    let frame_count = (length as usize) / (CHANNEL_COUNT as usize * 2);
    let mut scratch = vec![0.0f32; frame_count * CHANNEL_COUNT as usize];
    mixer.render_stereo_f32(&mut scratch);
    let out = unsafe {
        std::slice::from_raw_parts_mut(buffer as *mut i16, frame_count * CHANNEL_COUNT as usize)
    };
    for (dst, &sample) in out.iter_mut().zip(scratch.iter()) {
        *dst = (sample * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
    }
    let written = (frame_count * CHANNEL_COUNT as usize * 2) as i32;
    CALLBACK_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    written
}

unsafe extern "C" fn on_error(_renderer: *mut c_void, _user_data: *mut c_void, code: i32) -> i32 {
    log::error!("OHOS OHAudio renderer error code={}", code);
    0
}

pub struct CpalAudioSink;

impl CpalAudioSink {
    pub fn start<F>(make_mixer: F) -> Result<(Arc<SoftwareMixer>, Self), String>
    where
        F: FnOnce(u32) -> Arc<SoftwareMixer>,
    {
        let mixer = make_mixer(SAMPLE_RATE as u32);
        unsafe {
            let api = load_api()?;
            let mut builder: *mut c_void = std::ptr::null_mut();
            let rc = (api.create_builder)(&mut builder, AUDIOSTREAM_TYPE_RENDERER);
            if rc != AUDIOSTREAM_SUCCESS || builder.is_null() {
                return Err(format!("OH_AudioStreamBuilder_Create failed: {rc}"));
            }

            let steps = [
                (
                    "SetSamplingRate",
                    (api.set_sampling_rate)(builder, SAMPLE_RATE),
                ),
                (
                    "SetChannelCount",
                    (api.set_channel_count)(builder, CHANNEL_COUNT),
                ),
                (
                    "SetSampleFormat",
                    (api.set_sample_format)(builder, AUDIOSTREAM_SAMPLE_S16LE),
                ),
            ];
            for (name, result) in steps {
                if result != AUDIOSTREAM_SUCCESS {
                    if let Some(release) = api.release_builder {
                        release(builder);
                    }
                    return Err(format!("OH_AudioStreamBuilder_{name} failed: {result}"));
                }
            }
            if let Some(set_latency) = api.set_latency_mode {
                set_latency(builder, AUDIOSTREAM_LATENCY_MODE_FAST);
            }
            if let Some(set_usage) = api.set_usage {
                set_usage(builder, AUDIOSTREAM_USAGE_GAME);
            }

            let callbacks = OhosRendererCallbacks {
                on_write_data: Some(on_write_data),
                on_stream_event: None,
                on_interrupt_event: None,
                on_error: Some(on_error),
            };
            let rc = (api.set_renderer_callback)(builder, callbacks, std::ptr::null_mut());
            if rc != AUDIOSTREAM_SUCCESS {
                if let Some(release) = api.release_builder {
                    release(builder);
                }
                return Err(format!(
                    "OH_AudioStreamBuilder_SetRendererCallback failed: {rc}"
                ));
            }

            let mut renderer: *mut c_void = std::ptr::null_mut();
            let rc = (api.generate_renderer)(builder, &mut renderer);
            if let Some(release) = api.release_builder {
                release(builder);
            }
            if rc != AUDIOSTREAM_SUCCESS || renderer.is_null() {
                return Err(format!(
                    "OH_AudioStreamBuilder_GenerateRenderer failed: {rc}"
                ));
            }

            *ACTIVE_MIXER.lock().map_err(|e| e.to_string())? = Some(mixer.clone());
            let rc = (api.start_renderer)(renderer);
            if rc != AUDIOSTREAM_SUCCESS {
                return Err(format!("OH_AudioRenderer_Start failed: {rc}"));
            }
            log::info!(
                "OHOS OHAudio renderer started rate={} channels={} format=S16LE",
                SAMPLE_RATE,
                CHANNEL_COUNT
            );
            Ok((mixer, Self))
        }
    }
}

impl Drop for CpalAudioSink {
    fn drop(&mut self) {
        // Keep the renderer alive for the entire process lifetime (see module docs).
        let count = CALLBACK_COUNT.load(std::sync::atomic::Ordering::Relaxed);
        log::info!("OHOS OHAudio sink dropped after {} render callbacks", count);
    }
}
