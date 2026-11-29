use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub struct SceCommandGetCombat {
    var: i16,
}

impl SceCommand for SceCommandGetCombat {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        // Preserve the legacy unarmed path until CombatBoss is connected to
        // the live host; tracked battles use their verified native result.
        let result = state
            .global_state()
            .story_battle()
            .script_result()
            .unwrap_or(true);
        state
            .context_mut()
            .current_proc_context_mut()
            .set_local(self.var, i32::from(result));
        true
    }
}

impl SceCommandGetCombat {
    pub fn new(var: i16) -> Self {
        Self { var }
    }
}
