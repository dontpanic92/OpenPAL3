use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandIfInTeam {
    role_id: i32,
}

impl SceCommand for SceCommandIfInTeam {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let in_team = !state.asset_mgr().game().is_pal3_family()
            || state
                .global_state()
                .persistent_state()
                .party()
                .contains(self.role_id);
        state.fop_state_mut().push_value(in_team);
        true
    }
}

impl SceCommandIfInTeam {
    pub fn new(role_id: i32) -> Self {
        Self { role_id }
    }
}
