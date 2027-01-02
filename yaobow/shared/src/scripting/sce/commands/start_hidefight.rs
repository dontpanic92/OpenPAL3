use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandEntryHideAndSeek {}

impl SceCommand for SceCommandEntryHideAndSeek {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        state.request_hide_and_seek_entry();
        true
    }
}

impl SceCommandEntryHideAndSeek {
    pub fn new() -> Self {
        Self {}
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandStartHideFight {}

impl SceCommand for SceCommandStartHideFight {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        state.call_proc(1701);
        true
    }
}

impl SceCommandStartHideFight {
    pub fn new() -> Self {
        Self {}
    }
}
