use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleInput {
    enable_input: i32,
}

impl SceCommand for SceCommandRoleInput {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        state.global_state_mut().apply_role_input(self.enable_input);

        // don't draw curtain when enable player's input
        if self.enable_input != 0 {
            state.set_curtain(0.);
        }
        true
    }
}

impl SceCommandRoleInput {
    pub fn new(enable_input: i32) -> Self {
        Self { enable_input }
    }
}
