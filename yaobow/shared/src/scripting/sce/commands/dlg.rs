use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::{comdef::ISceneManager, input::Key, radiance::UiManager, ui::UiMouseButton};

#[derive(Debug, Clone)]
pub struct SceCommandDlg {
    text: String,
    dlg_end: bool,
    opening_frame: bool,
}

impl SceCommand for SceCommandDlg {
    fn initialize(&mut self, _scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        state.global_state_mut().set_adv_input_enabled(false);
        state.begin_dialog();
    }

    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        ui: &UiManager,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        if self.dlg_end {
            state.clear_dialog_avatar();
            return true;
        }

        // Native Dlg performs its initial panel update with zero delta.
        state.render_dialog(
            self.text.as_ref(),
            if self.opening_frame { 0. } else { delta_sec },
        );
        self.opening_frame = false;

        // Retire on the next frame so closing input cannot retrigger scene interaction.
        let advance = state.input().get_key_state(Key::Space).pressed()
            || state.input().get_key_state(Key::GamePadEast).pressed()
            || state.input().get_key_state(Key::GamePadSouth).pressed()
            || ui.is_mouse_clicked(UiMouseButton::Left);
        self.dlg_end = state.fast_forward() || (advance && !state.advance_dialog_page());

        false
    }
}

impl SceCommandDlg {
    pub fn new(text: String) -> Self {
        Self {
            text: text.replace("\\n", "\n"),
            dlg_end: false,
            opening_frame: true,
        }
    }
}
