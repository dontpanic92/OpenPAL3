use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub struct SceCommandGetTimeSel {
    var: i16,
}

impl SceCommand for SceCommandGetTimeSel {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let context = state.context_mut().current_proc_context_mut();
        context.set_local(self.var, context.get_timesel());
        true
    }
}

impl SceCommandGetTimeSel {
    pub fn new(var: i16) -> Self {
        Self { var }
    }
}
