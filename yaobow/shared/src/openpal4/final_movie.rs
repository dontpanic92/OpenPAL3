use std::{
    rc::{Rc, Weak},
    sync::Arc,
};

use radiance::{audio::AudioMix, input::Key, rendering::VideoPlayer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Poll {
    Pending,
    Close,
    Finish,
    Cancel,
}

pub(super) struct FinalMovieWaiter {
    script_wait: Weak<()>,
    mix: Arc<AudioMix>,
    saved_music: f32,
    closed: bool,
    pub(super) size: Option<(u32, u32)>,
    pub(super) texture: Option<radiance::ui::VideoFrameHandle>,
}

impl FinalMovieWaiter {
    pub(super) fn new(script_wait: &Rc<()>, mix: Arc<AudioMix>, size: Option<(u32, u32)>) -> Self {
        let saved_music = mix.music();
        mix.set_music(0.);
        Self {
            script_wait: Rc::downgrade(script_wait),
            mix,
            saved_music,
            closed: false,
            size,
            texture: None,
        }
    }

    pub(super) fn poll(&self, eof: bool, unfinished: bool, key_down: Option<Key>) -> Poll {
        if self.script_wait.upgrade().is_none() {
            Poll::Cancel
        } else if self.closed {
            Poll::Finish
        } else if eof || (unfinished && key_down == Some(Key::Escape)) {
            Poll::Close
        } else {
            Poll::Pending
        }
    }

    pub(super) fn close(&mut self, player: &mut VideoPlayer) {
        player.stop();
        self.closed = true;
    }
}

impl Drop for FinalMovieWaiter {
    fn drop(&mut self) {
        self.mix.set_music(self.saved_music);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiter() -> (Rc<()>, Arc<AudioMix>, FinalMovieWaiter) {
        let script = Rc::new(());
        let mix = Arc::new(AudioMix::new(0.625, 0.5));
        let waiter = FinalMovieWaiter::new(&script, mix.clone(), Some((640, 480)));
        (script, mix, waiter)
    }

    #[test]
    fn final_movie_eof_waits_until_the_poll_after_close() {
        let (_script, mix, mut waiter) = waiter();
        assert_eq!(waiter.poll(true, false, None), Poll::Close);
        waiter.close(&mut VideoPlayer::new());
        assert_eq!(mix.music(), 0.);
        assert_eq!(waiter.poll(false, false, None), Poll::Finish);
        drop(waiter);
        assert_eq!(mix.music(), 0.625);
        assert_eq!(mix.sound(), 0.5);
    }

    #[test]
    fn final_movie_escape_closes_only_on_an_unfinished_frame() {
        let (_script, mix, mut waiter) = waiter();
        assert_eq!(
            waiter.poll(false, true, Some(Key::GamePadSouth)),
            Poll::Pending
        );
        assert_eq!(waiter.poll(false, false, Some(Key::Escape)), Poll::Pending);
        assert_eq!(waiter.poll(false, true, Some(Key::Escape)), Poll::Close);
        waiter.close(&mut VideoPlayer::new());
        assert_eq!(mix.music(), 0.);
        assert_eq!(waiter.poll(false, false, None), Poll::Finish);
    }

    #[test]
    fn final_movie_forced_cancel_does_not_wait_for_the_close_callback() {
        let (script, mix, waiter) = waiter();
        assert_eq!(waiter.poll(false, true, None), Poll::Pending);
        drop(script);
        assert_eq!(waiter.poll(false, true, None), Poll::Cancel);
        drop(waiter);
        assert_eq!(mix.music(), 0.625);
    }
}
