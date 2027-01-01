//! C ABI entry point used by the HarmonyOS NAPI host (`libyaobow_lib.so`).

use super::{BootOptions, create_application};
use radiance::comdef::IApplicationExt;
use radiance::input::{Axis, Key, ohos_input};
use shared::GameType;
use shared::video::playback as movie_control;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::sync::atomic::{AtomicBool, Ordering};

static STARTED: AtomicBool = AtomicBool::new(false);

/// Returns 1 while a scripted movie is playing (the ArkTS overlay shows the
/// "skip movie" button), 0 otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn yaobow_ohos_is_movie_playing() -> i32 {
    i32::from(movie_control::is_playing())
}

/// Ask the currently playing movie to stop. Returns 1 when the request was
/// recorded (a movie is playing), 0 when there is nothing to skip.
#[unsafe(no_mangle)]
pub extern "C" fn yaobow_ohos_request_movie_skip() -> i32 {
    i32::from(movie_control::request_skip())
}

/// Inject a held key by name (e.g. "space", "escape", "left"). The state
/// persists until released or `yaobow_ohos_release_input` is called.
#[unsafe(no_mangle)]
pub extern "C" fn yaobow_ohos_inject_key(name: *const c_char, down: i32) -> i32 {
    if name.is_null() {
        return -1;
    }
    let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str() else {
        return -1;
    };
    let Some(key) = Key::from_name(name) else {
        return -1;
    };
    ohos_input::inject_key(key, down != 0);
    0
}

/// Set a virtual gamepad axis value; `name` is e.g. "rightstickx".
#[unsafe(no_mangle)]
pub extern "C" fn yaobow_ohos_inject_axis(name: *const c_char, value: f32) -> i32 {
    if name.is_null() {
        return -1;
    }
    let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str() else {
        return -1;
    };
    let Some(axis) = Axis::from_name(name) else {
        return -1;
    };
    ohos_input::inject_axis(axis, value);
    0
}

/// Release every injected key and centre all injected axes.
#[unsafe(no_mangle)]
pub extern "C" fn yaobow_ohos_release_input() {
    ohos_input::release_all();
}

/// Game selected for this build. The OHOS host builds one engine library per
/// game (`--no-default-features --features pal3` or `pal3a`); honour the
/// corresponding cargo feature so PAL3A gets its own game-specific behaviour.
fn configured_game_type() -> GameType {
    #[cfg(feature = "pal3a")]
    {
        GameType::PAL3A
    }
    #[cfg(not(feature = "pal3a"))]
    {
        GameType::PAL3
    }
}

/// Start the engine with the unpacked asset directory.
/// Must be called on a dedicated background thread: the radiance OHOS
/// event loop runs at 30 fps until `radiance_ohos_request_exit` is called.
/// Returns 0 on clean exit, -1 if already started, -2 for an invalid path.
#[unsafe(no_mangle)]
pub extern "C" fn yaobow_ohos_start(asset_path: *const c_char) -> i32 {
    if STARTED.swap(true, Ordering::SeqCst) {
        return -1;
    }
    let path = if asset_path.is_null() {
        None
    } else {
        match unsafe { CStr::from_ptr(asset_path) }.to_str() {
            Ok(s) if !s.is_empty() => Some(s.to_owned()),
            _ => None,
        }
    };
    if path.is_none() {
        return -2;
    }
    let path = path.unwrap();
    unsafe { std::env::set_var("PAL3_ASSET_PATH", &path) };
    // radiance is game-agnostic: hand it its writable data directory.
    if std::env::var_os("RADIANCE_DATA_DIR").is_none()
        && let Some(parent) = std::path::Path::new(&path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
    {
        unsafe { std::env::set_var("RADIANCE_DATA_DIR", parent) };
    }

    radiance::application::Application::set_panic_hook();
    shared::init_perf_from_env();
    shared::theme_runtime::register_yaobow_theme();
    shared::video::register_opengb_video_decoders();

    let opts = BootOptions::for_game(configured_game_type()).with_asset_path(path);
    let app = create_application(opts);
    app.initialize();
    {
        let app2 = app.clone();
        app.add_engine_ready_callback(Box::new(move || {
            shared::theme_runtime::apply_runtime_theme(&app2);
        }));
    }
    // Advance the on-device full pipeline prewarm a few variants per frame
    // (title screen included), so a fresh install builds its own pipeline
    // cache before any scene load can trigger the driver shader compiler.
    let inner = app.inner::<radiance::application::Application>();
    inner.add_frame_callback(Box::new(|core| {
        let rendering = core.rendering_engine();
        shared::openpal3::presentation::prewarm::frame_step(&rendering, 1);
    }));
    app.run();
    0
}
