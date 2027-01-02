use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandTestGoto {
    addr: u32,
}

impl SceCommand for SceCommandTestGoto {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if !state.fop_state_mut().value().unwrap() {
            state.context_mut().jump_to(self.addr);
        }
        true
    }
}

impl SceCommandTestGoto {
    pub fn new(addr: u32) -> Self {
        Self { addr }
    }
}
