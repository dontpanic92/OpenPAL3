use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandNop {}

impl SceCommand for SceCommandNop {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        _state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        true
    }
}

impl SceCommandNop {
    pub fn new() -> Self {
        Self {}
    }
}
