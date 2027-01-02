use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandDlgSel {
    list: Vec<String>,
}

impl SceCommand for SceCommandDlgSel {
    fn initialize(&mut self, _scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        state.global_state_mut().set_adv_input_enabled(false);
        state.begin_dialog_selection(&self.list);
    }

    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let selected = if state.fast_forward() {
            0
        } else {
            state.render_dialog_selection()
        };
        if selected < 0 {
            return false;
        }
        state
            .context_mut()
            .current_proc_context_mut()
            .set_dlgsel(selected);
        true
    }
}

impl SceCommandDlgSel {
    pub fn new(mut list: Vec<String>) -> Self {
        list.reverse();
        Self { list }
    }
}
