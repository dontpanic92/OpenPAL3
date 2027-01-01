//! Global scripted-movie playback control.
//!
//! Script commands (e.g. `SceCommandMovie`), in-game UI and any frontend
//! overlay all need to know whether a movie is currently playing and to
//! request skipping it. Keeping this gameplay state in one place lets a
//! platform overlay (for example a virtual "skip movie" button) drive movie
//! playback without teaching the platform input layer about game states.

use std::sync::atomic::{AtomicBool, Ordering};

static PLAYING: AtomicBool = AtomicBool::new(false);
static SKIP_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Record whether a scripted movie is currently playing.
pub fn set_playing(playing: bool) {
    PLAYING.store(playing, Ordering::SeqCst);
    if !playing {
        SKIP_REQUESTED.store(false, Ordering::SeqCst);
    }
}

/// Whether a scripted movie is currently playing.
pub fn is_playing() -> bool {
    PLAYING.load(Ordering::SeqCst)
}

/// Ask the currently playing movie to stop. Returns `false` (and records
/// nothing) when no movie is playing, so a stale request can never skip the
/// next movie.
pub fn request_skip() -> bool {
    if PLAYING.load(Ordering::SeqCst) {
        SKIP_REQUESTED.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

/// One-shot consume of a pending skip request.
pub fn take_skip_request() -> bool {
    SKIP_REQUESTED.swap(false, Ordering::SeqCst)
}
