//! Global synthetic input state used by the HarmonyOS virtual gamepad and the
//! "skip movie" button.
//!
//! The ArkTS overlay calls into the NAPI bridge, which maps key names to
//! [`Key`] / [`Axis`] and writes this process-global state. On HarmonyOS the
//! keyboard/gamepad backends are no-ops, so [`CoreInputEngine`](super::CoreInputEngine)
//! overlays the injected key/axis state on top of the (empty) platform state
//! every frame.
//!
//! The movie playback flag is shared between the script command
//! (`SceCommandMovie`) and the UI so the overlay can show a skip button only
//! while a movie is actually playing.

use super::{Axis, Key, KeyState};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const KEY_COUNT: usize = Key::Unknown as usize + 1;
const AXIS_COUNT: usize = Axis::Unknown as usize + 1;

static KEY_DOWN: [AtomicBool; KEY_COUNT] = [const { AtomicBool::new(false) }; KEY_COUNT];
/// One-shot press edges, consumed by readers that poll at frame boundaries
/// (e.g. the ImGui platform adapter). A quick tap can toggle `KEY_DOWN` on and
/// off between two polls, so the edge is latched separately until consumed.
static KEY_PULSE: [AtomicBool; KEY_COUNT] = [const { AtomicBool::new(false) }; KEY_COUNT];
static AXIS_BITS: [AtomicU32; AXIS_COUNT] = [const { AtomicU32::new(0) }; AXIS_COUNT];
static MOVIE_PLAYING: AtomicBool = AtomicBool::new(false);
static MOVIE_SKIP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Press or release an injected key. The state is held until changed again,
/// mirroring a physically held key.
pub fn inject_key(key: Key, down: bool) {
    let idx = key as usize;
    if idx < KEY_COUNT && key != Key::Unknown {
        KEY_DOWN[idx].store(down, Ordering::SeqCst);
        if down {
            KEY_PULSE[idx].store(true, Ordering::SeqCst);
        }
    }
}

/// Whether an injected key is currently held down.
pub fn is_key_down(key: Key) -> bool {
    let idx = key as usize;
    if idx < KEY_COUNT && key != Key::Unknown {
        KEY_DOWN[idx].load(Ordering::SeqCst)
    } else {
        false
    }
}

/// Consume a latched press edge for `key`, returning `true` once per injected
/// key-down transition.
pub fn take_key_pulse(key: Key) -> bool {
    let idx = key as usize;
    if idx < KEY_COUNT && key != Key::Unknown {
        KEY_PULSE[idx].swap(false, Ordering::SeqCst)
    } else {
        false
    }
}

pub fn release_all_keys() {
    for (slot, pulse) in KEY_DOWN.iter().zip(KEY_PULSE.iter()) {
        slot.store(false, Ordering::SeqCst);
        pulse.store(false, Ordering::SeqCst);
    }
}

/// Set an injected analog axis value in `[-1.0, 1.0]`.
pub fn inject_axis(axis: Axis, value: f32) {
    let idx = axis as usize;
    if idx < AXIS_COUNT && axis != Axis::Unknown {
        let v = if value.is_finite() {
            value.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        AXIS_BITS[idx].store(v.to_bits(), Ordering::SeqCst);
    }
}

pub fn reset_axes() {
    for slot in AXIS_BITS.iter() {
        slot.store(0, Ordering::SeqCst);
    }
}

/// Reset every injected key and axis (e.g. when the overlay is hidden while
/// the player is still holding a virtual button).
pub fn release_all() {
    release_all_keys();
    reset_axes();
}

/// Overlay injected key state onto the per-frame writer buffer (`last_key_states`)
/// before it is swapped into the published frame state. `current` is the state
/// published for the previous frame and is used to synthesize press / release
/// edges exactly like the platform callbacks do.
pub(crate) fn apply_key_overlay(last: &mut [KeyState], current: &[KeyState]) {
    let n = KEY_COUNT.min(last.len()).min(current.len());
    for i in 0..n {
        let want = KEY_DOWN[i].load(Ordering::SeqCst);
        let was_down = current[i].is_down();
        if want && !was_down {
            last[i].set_down(true);
            last[i].set_pressed(true);
        } else if !want && was_down {
            last[i].set_down(false);
            last[i].set_released(true);
        } else {
            last[i].set_down(want);
        }
    }
}

/// Publish the injected axis values. HarmonyOS has no gamepad backend writing
/// `axis_states`, so writing every axis here is equivalent to an idle pad.
pub(crate) fn apply_axis_overlay(axes: &mut [super::AxisState]) {
    let n = AXIS_COUNT.min(axes.len());
    for i in 0..n {
        let value = f32::from_bits(AXIS_BITS[i].load(Ordering::SeqCst));
        axes[i].set_value(value);
    }
}

/// Called by `SceCommandMovie` when a movie starts / stops playing.
pub fn set_movie_playing(playing: bool) {
    MOVIE_PLAYING.store(playing, Ordering::SeqCst);
    if !playing {
        MOVIE_SKIP_REQUESTED.store(false, Ordering::SeqCst);
    }
}

pub fn is_movie_playing() -> bool {
    MOVIE_PLAYING.load(Ordering::SeqCst)
}

/// Request skipping the currently playing movie. Returns `false` (and records
/// nothing) when no movie is playing so a stale request can never skip the
/// next movie.
pub fn request_movie_skip() -> bool {
    if MOVIE_PLAYING.load(Ordering::SeqCst) {
        MOVIE_SKIP_REQUESTED.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

/// One-shot consume of the skip request.
pub fn take_movie_skip() -> bool {
    MOVIE_SKIP_REQUESTED.swap(false, Ordering::SeqCst)
}
