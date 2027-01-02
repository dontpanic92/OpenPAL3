use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandDlgTime {
    text: String,
    opening_frame: bool,
    finished: bool,
}

impl SceCommand for SceCommandDlgTime {
    fn initialize(&mut self, _scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        state.global_state_mut().set_adv_input_enabled(false);
        state.begin_timed_dialog();
    }

    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        if self.finished {
            state.clear_dialog_avatar();
            return true;
        }
        let result = if state.fast_forward() {
            0
        } else {
            // Showing the prompt must not consume the input that opened it.
            state.render_timed_dialog(
                &self.text,
                if self.opening_frame { 0. } else { delta_sec },
                !self.opening_frame,
            )
        };
        self.opening_frame = false;
        if result >= 0 {
            state
                .context_mut()
                .current_proc_context_mut()
                .set_timesel(result);
            self.finished = true;
        }
        false
    }
}

impl SceCommandDlgTime {
    pub fn new(text: String) -> Self {
        Self {
            text: text.replace("\\n", "\n"),
            opening_frame: true,
            finished: false,
        }
    }
}
