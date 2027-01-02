use super::fade_in::SCE_COMMAND_FADE_IN_TIMEOUT;
use crate::scripting::sce::{
    SceCommand, SceState,
    fade::{FadeKind, FadeWait},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandFadeInWhite {
    spent: f32,
    native: FadeWait,
}

impl SceCommand for SceCommandFadeInWhite {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        if let Some(done) = state.poll_native_fade(&mut self.native) {
            return done;
        }
        let opacity = 1. - self.spent / SCE_COMMAND_FADE_IN_TIMEOUT;

        state.set_curtain(-opacity);
        self.spent += delta_sec;

        if state.fast_forward() || self.spent >= SCE_COMMAND_FADE_IN_TIMEOUT {
            state.set_curtain(0.);
            true
        } else {
            false
        }
    }
}

impl SceCommandFadeInWhite {
    pub fn new() -> Self {
        Self {
            spent: 0.,
            native: FadeWait::new(FadeKind::WhiteIn),
        }
    }
}
